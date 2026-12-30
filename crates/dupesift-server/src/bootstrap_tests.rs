use super::*;
use axum::{body::Body, http::Request};
use tower::util::ServiceExt;

#[tokio::test]
async fn foreign_database_keeps_bootstrap_alive_without_update_choices() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("explicit-foreign.db");
    let db = dupesift_db::open_in_memory().unwrap();
    db.conn().execute_batch("PRAGMA application_id=0; DELETE FROM schema_migrations WHERE version>1; UPDATE schema_migrations SET name='initial_schema';").unwrap();
    db.vacuum_into(&path).unwrap();
    drop(db);
    let before = std::fs::read(&path).unwrap();
    // Isolate the explicit environment override from the parallel harness.
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "bootstrap_tests::foreign_path_override_child",
            "--nocapture",
        ])
        .env("DUPESIFT_TEST_FOREIGN_DB", &path)
        .env("DUPESIFT_DB", &path)
        .status()
        .unwrap();
    assert!(child.success());
    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    assert!(
        crate::startup::run_startup_gate(&path, &state)
            .await
            .unwrap()
            .is_none()
    );
    let response = bootstrap::create_bootstrap_routes(state)
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(snapshot["code"], "storage.foreign_database");
    assert_eq!(snapshot["allowed_choices"], serde_json::json!([]));
    assert_eq!(snapshot["retry_available"], false);
    assert_eq!(before, std::fs::read(&path).unwrap());
    for suffix in ["-wal", "-shm", ".update-state.json"] {
        assert!(
            !temp
                .path()
                .join(format!("explicit-foreign.db{suffix}"))
                .exists()
        );
    }
}

#[tokio::test]
async fn main_startup_keeps_foreign_database_on_bootstrap_recovery_path() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("explicit-foreign.db");
    let db = dupesift_db::open_in_memory().unwrap();
    db.conn()
        .execute_batch("PRAGMA application_id=0; DELETE FROM schema_migrations WHERE version>1;")
        .unwrap();
    db.vacuum_into(&path).unwrap();
    drop(db);

    let mut lock_path = path.as_os_str().to_os_string();
    lock_path.push(".update.lock");
    let lock_path = std::path::PathBuf::from(lock_path);
    assert!(!lock_path.exists());
    let lock = crate::startup::acquire_update_lock(&path)
        .expect("foreign database must not abort the HTTP startup flow");
    assert!(lock.is_none());
    assert!(!lock_path.exists());

    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    assert!(
        crate::startup::run_startup_gate(&path, &state)
            .await
            .unwrap()
            .is_none()
    );
    let response = bootstrap::create_bootstrap_routes(state)
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(snapshot["code"], "storage.foreign_database");
}

#[test]
fn foreign_path_override_child() {
    let Some(path) = std::env::var_os("DUPESIFT_TEST_FOREIGN_DB") else {
        return;
    };
    let config = crate::config::ServerConfig::from_env();
    assert_eq!(config.db_path, std::path::PathBuf::from(path));
    assert!(dupesift_db::inspect_compatibility(&config.db_path).is_err());
}

#[tokio::test]
async fn finalizing_retry_publishes_completion_without_reapplying_database() {
    for choice in ["migrate", "rebuild"] {
        let (_temp, path, state, app) = review_decision_fixture().await;
        let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(mut sidecar) =
            dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
        else {
            panic!("sidecar")
        };
        sidecar.phase = "applying_update".to_owned();
        sidecar.choice = Some(choice.to_owned());
        sidecar.operation_id = Some("retry-op".to_owned());
        sidecar.apply_step = Some("Decided".to_owned());
        sidecar.target_contract = Some(if choice == "rebuild" {
            dupesift_daemon::update_sidecar::TargetContract::for_rebuild(
                dupesift_db::LATEST_VERSION,
            )
        } else {
            dupesift_daemon::update_sidecar::TargetContract::for_migrate(
                dupesift_db::LATEST_VERSION,
            )
        });
        dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();
        dupesift_daemon::update_executor::execute_update(
            &path,
            &dupesift_daemon::update_executor::UpdateExecutionOptions {
                choice: choice.to_owned(),
                plan_id: "review-plan".to_owned(),
                operation_id: "retry-op".to_owned(),
            },
        )
        .unwrap();
        let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(mut completed) =
            dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
        else {
            panic!("sidecar")
        };
        completed.phase = "applying_update".to_owned();
        completed.apply_step = Some("Finalizing".to_owned());
        dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &completed).unwrap();
        let before = std::fs::read(&path).unwrap();
        let backups = std::fs::read_dir(path.parent().unwrap().join("backups"))
            .unwrap()
            .count();
        // 이전 프로세스의 메모리 상태 없이 재시작 경계를 확인한다.
        let restarted = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
        assert!(
            crate::startup::run_startup_gate(&path, &restarted)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            *restarted.phase.read().await,
            bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired
        );
        assert_eq!(before, std::fs::read(&path).unwrap());
        let restarted_app = bootstrap::create_bootstrap_routes(restarted.clone());
        assert_eq!(
            restarted_app
                .oneshot(retry_request("retry-op"))
                .await
                .unwrap()
                .status(),
            axum::http::StatusCode::ACCEPTED,
            "{choice}"
        );
        restarted.drain_update().await;
        let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(result) =
            dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
        else {
            panic!("sidecar")
        };
        assert_eq!(result.phase, "completed");
        assert_eq!(result.library_uuid, completed.library_uuid);
        assert_eq!(before, std::fs::read(&path).unwrap());
        assert_eq!(
            backups,
            std::fs::read_dir(path.parent().unwrap().join("backups"))
                .unwrap()
                .count()
        );
        drop((state, app));
    }
}

async fn interrupted_fixture_with_token(
    step: &str,
    token: Option<&str>,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    bootstrap::BootstrapState,
    Router,
) {
    let (temp, path, state, app) = review_decision_fixture_with_token(token).await;
    let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(mut sidecar) =
        dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
    else {
        panic!("sidecar")
    };
    sidecar.phase = dupesift_daemon::update_sidecar::PHASE_APPLYING_UPDATE.to_owned();
    sidecar.apply_step = Some(step.to_owned());
    sidecar.choice = Some("migrate".to_owned());
    sidecar.operation_id = Some("retry-op".to_owned());
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();
    // 같은 프로세스에서 실행이 실패한 직후(start_update의 실패 처리)와 같은 상태를 만든다.
    // 재시작 뒤 DB 변경 전 단계는 시작 게이트가 다시 묻는다(아래 별도 테스트).
    state.set_db_path(path.clone()).await;
    state
        .set_recovery_required("synthetic failure".to_owned())
        .await;
    state.assess_recovery(path.clone()).await;
    (temp, path, state, app)
}

async fn interrupted_fixture(
    step: &str,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    bootstrap::BootstrapState,
    Router,
) {
    interrupted_fixture_with_token(step, None).await
}

#[tokio::test]
async fn restart_after_unapplied_failure_archives_record_and_asks_again() {
    for step in ["Decided", "BackupFailed", "BackupWritten"] {
        let (temp, path, state, _app) = review_decision_fixture().await;
        // 실제 구버전 DB에서 시작 게이트가 세운 계획을 실패 상태로 바꾼다.
        std::fs::remove_file(dupesift_daemon::update_sidecar::sidecar_path_for(&path)).unwrap();
        std::fs::remove_file(&path).unwrap();
        dupesift_db::test_support::create_file_with_migrations(
            &path,
            &dupesift_db::MIGRATIONS[..1],
        )
        .unwrap();
        crate::startup::run_startup_gate(&path, &state)
            .await
            .unwrap();
        let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(mut sidecar) =
            dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
        else {
            panic!("sidecar")
        };
        sidecar.phase = dupesift_daemon::update_sidecar::PHASE_UPDATE_FAILED.to_owned();
        sidecar.apply_step = Some(step.to_owned());
        sidecar.choice = Some("rebuild".to_owned());
        sidecar.operation_id = Some("old-op".to_owned());
        sidecar.failure_reason = Some("I/O error: Invalid argument (os error 22)".to_owned());
        // 컨테이너 재생성처럼 파일 식별이 바뀌어도 갇히지 않아야 한다.
        sidecar.source_identity.file_id = Some("synthetic-old-inode".to_owned());
        dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();
        let before = std::fs::read(&path).unwrap();

        let outcome = crate::startup::run_startup_gate(&path, &state)
            .await
            .unwrap();
        assert!(outcome.is_none(), "{step}");
        assert_eq!(
            *state.phase.read().await,
            bootstrap::BootstrapPhase::AwaitingUpdateDecision,
            "{step}"
        );
        let message = state.message.read().await.clone().unwrap();
        assert!(message.contains("os error 22"), "{step}: {message}");
        assert_eq!(before, std::fs::read(&path).unwrap(), "{step}");
        let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(fresh) =
            dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
        else {
            panic!("sidecar")
        };
        assert_eq!(fresh.phase, "awaiting_update_decision", "{step}");
        assert!(fresh.operation_id.is_none(), "{step}");
        assert_eq!(fresh.library_uuid, sidecar.library_uuid, "{step}");
        let archived = std::fs::read_dir(temp.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".abandoned-old-op.json")
            });
        assert!(archived, "{step}");
    }
}

fn retry_request(operation: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/bootstrap/retry")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"plan_id":"review-plan","operation_id":"{operation}"}}"#
        )))
        .unwrap()
}

#[tokio::test]
async fn explicit_retry_unchanged_source_completes_recorded_operation() {
    let (_temp, path, state, app) = interrupted_fixture("Decided").await;
    let response = app.oneshot(retry_request("retry-op")).await.unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::ACCEPTED);
    state.drain_update().await;
    let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(sidecar) =
        dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
    else {
        panic!("sidecar")
    };
    assert_eq!(sidecar.phase, "completed");
    assert_eq!(sidecar.operation_id.as_deref(), Some("retry-op"));
    assert_eq!(sidecar.choice.as_deref(), Some("migrate"));
}

#[tokio::test]
async fn explicit_retry_rejects_partial_application_and_stale_operation() {
    for step in ["Migrating", "Rebuilding", "Publishing", "BackupWritten"] {
        let (_temp, path, _state, app) = interrupted_fixture(step).await;
        let before = std::fs::read(&path).unwrap();
        assert_eq!(
            app.oneshot(retry_request("retry-op"))
                .await
                .unwrap()
                .status(),
            axum::http::StatusCode::CONFLICT,
            "{step}"
        );
        assert_eq!(before, std::fs::read(&path).unwrap());
    }
    let (_temp, _path, _state, app) = interrupted_fixture("Decided").await;
    assert_eq!(
        app.oneshot(retry_request("stale-op"))
            .await
            .unwrap()
            .status(),
        axum::http::StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn explicit_retry_rechecks_source_and_authentication() {
    // 1. With configured token, unauthenticated retry is rejected (401 Unauthorized)
    let (_temp_auth, _path_auth, _state_auth, app_auth) =
        interrupted_fixture_with_token("Decided", Some("synthetic-token")).await;
    assert_eq!(
        app_auth
            .oneshot(retry_request("retry-op"))
            .await
            .unwrap()
            .status(),
        axum::http::StatusCode::UNAUTHORIZED
    );

    // 2. Without configured token, retry proceeds past auth to source identity recheck
    let (_temp, path, _state, app) = interrupted_fixture("Decided").await;
    std::fs::write(&path, b"synthetic replacement").unwrap();
    assert_eq!(
        app.oneshot(retry_request("retry-op"))
            .await
            .unwrap()
            .status(),
        axum::http::StatusCode::CONFLICT
    );
    assert_eq!(std::fs::read(&path).unwrap(), b"synthetic replacement");
}

#[tokio::test]
async fn explicit_retry_validates_preserved_snapshot_and_deduplicates_requests() {
    for corrupt in [false, true] {
        let (_temp, path, state, app) = interrupted_fixture("Decided").await;
        let artifact = dupesift_daemon::test_support::snapshot_raw_readonly(
            &path,
            &path.parent().unwrap().join("backups"),
            123,
        )
        .unwrap();
        let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(mut sidecar) =
            dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
        else {
            panic!("sidecar")
        };
        sidecar.apply_step = Some("BackupWritten".to_owned());
        sidecar.backup_ref = Some(artifact.clone());
        dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();
        // The interrupted attempt pinned its backup.
        let old_pin = artifact.path.with_extension("db.pin");
        std::fs::write(&old_pin, artifact.digest.as_bytes()).unwrap();
        if corrupt {
            std::fs::write(&artifact.path, b"synthetic corrupt snapshot").unwrap();
        }
        let (first, second) = tokio::join!(
            app.clone().oneshot(retry_request("retry-op")),
            app.oneshot(retry_request("retry-op"))
        );
        let expected = if corrupt {
            axum::http::StatusCode::CONFLICT
        } else {
            axum::http::StatusCode::ACCEPTED
        };
        assert_eq!(first.unwrap().status(), expected);
        assert_eq!(second.unwrap().status(), expected);
        state.drain_update().await;
        let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(result) =
            dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
        else {
            panic!("sidecar")
        };
        assert_eq!(
            result.phase,
            if corrupt {
                "applying_update"
            } else {
                "completed"
            }
        );
        assert!(artifact.path.exists());
        let replaced = result
            .backup_ref
            .as_ref()
            .is_some_and(|current| current.path != artifact.path);
        if !corrupt {
            assert_eq!(
                old_pin.exists(),
                !replaced,
                "a retry that writes a new backup unpins the superseded one; reusing it keeps the pin"
            );
        }
    }
}

#[tokio::test]
async fn explicit_retry_shutdown_does_not_accept_or_modify_sidecar() {
    let (_temp, path, state, app) = interrupted_fixture("BackupFailed").await;
    let before = std::fs::read(dupesift_daemon::update_sidecar::sidecar_path_for(&path)).unwrap();
    state.shutdown.trigger();
    assert_eq!(
        app.oneshot(retry_request("retry-op"))
            .await
            .unwrap()
            .status(),
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        before,
        std::fs::read(dupesift_daemon::update_sidecar::sidecar_path_for(&path)).unwrap()
    );
}

#[tokio::test]
async fn bootstrap_http_serves_state_and_shutdown_while_rpc_blocked() {
    let shutdown = dupesift_daemon::ShutdownToken::new();
    let state = bootstrap::BootstrapState::new(shutdown.clone());

    // 상태를 AwaitingUpdateDecision으로 설정
    state
        .set_awaiting_decision("plan-v41-to-v42".to_owned(), "synthetic update".to_owned())
        .await;

    let app = bootstrap::create_bootstrap_routes(state.clone());

    // 1. /health는 항상 200 OK (liveness)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK);

    // 2. /health/ready는 대기 중 503 Service Unavailable 및 헤더 포함
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health/ready")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp.headers()
            .get("X-dupesift-Bootstrap-State")
            .unwrap()
            .to_str()
            .unwrap(),
        "AwaitingUpdateDecision"
    );

    // 3. /api/bootstrap/state 조회
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK);

    // 4. /api/bootstrap/shutdown 긴급 종료
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bootstrap/shutdown")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
    assert!(
        shutdown.is_triggered(),
        "부트스트랩 종료 엔드포인트가 shutdown 토큰을 트리거해야 한다"
    );
}

#[tokio::test]
async fn rpc_blocked_until_bootstrap_running() {
    let shutdown = dupesift_daemon::ShutdownToken::new();
    let state = bootstrap::BootstrapState::new(shutdown.clone());

    let rpc_route = Router::new()
        .route("/api/rpc/test", axum::routing::post(|| async { "rpc_ok" }))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            bootstrap::block_rpc_during_bootstrap,
        ));

    // 1. Inspecting 상태일 때 503 반환
    let resp = rpc_route
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/rpc/test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert!(resp.headers().get("X-dupesift-Bootstrap-State").is_none());

    // 2. AwaitingUpdateDecision 상태일 때 503 및 헤더 포함
    state
        .set_awaiting_decision("plan-1".to_owned(), "update required".to_owned())
        .await;
    let resp = rpc_route
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/rpc/test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        resp.headers()
            .get("X-dupesift-Bootstrap-State")
            .unwrap()
            .to_str()
            .unwrap(),
        "AwaitingUpdateDecision"
    );

    // 3. Running 상태로 전환되면 통과 (200 OK)
    state.set_running().await;
    let resp = rpc_route
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/rpc/test")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK);
}

/// `/health/ready`는 `engine_status` RPC와 같은 판정을 쓴다. 폴더 탐색 실행기가 실패하면 RPC는
/// degraded인데 준비 확인은 200 running을 돌려줬다.
#[tokio::test]
async fn readiness_reports_a_failed_scan_executor_like_engine_status() {
    let dir = tempfile::tempdir().unwrap();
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
                dupesift_db::open_in_memory().unwrap(),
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
    let state = bootstrap::BootstrapState::new(shutdown.clone())
        .with_engine_status(Arc::clone(&engine_status))
        .with_handler_slot(Arc::new(tokio::sync::RwLock::new(Some(handler))));
    state.set_running().await;
    let resp = bootstrap::create_bootstrap_routes(state)
        .oneshot(
            Request::builder()
                .uri("/health/ready")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["state"], "degraded");
    shutdown.trigger();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn bootstrap_decision_validation() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("library.db");
    std::fs::write(&db_path, b"dummy db content").unwrap();

    let source_id =
        dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&db_path).unwrap();
    let sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "lib-uuid-1".to_owned(),
        source_id,
        "plan-v35-to-v42".to_owned(),
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(dupesift_db::LATEST_VERSION),
    );
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&db_path, &sidecar).unwrap();

    let shutdown = dupesift_daemon::ShutdownToken::new();
    let state = bootstrap::BootstrapState::new(shutdown.clone());
    state.set_db_path(db_path.clone()).await;
    state
        .set_awaiting_decision(
            "plan-v35-to-v42".to_owned(),
            "migration required".to_owned(),
        )
        .await;

    let app = bootstrap::create_bootstrap_routes(state.clone());

    // 1. 잘못된 plan_id는 400 Bad Request
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bootstrap/decide")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"plan_id":"wrong-plan","choice":"migrate"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);

    // 2. 잘못된 choice는 400 Bad Request
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bootstrap/decide")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"plan_id":"plan-v35-to-v42","choice":"invalid"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);

    // 3. 올바른 plan_id와 choice("migrate")는 202 Accepted 반환 및 ApplyingUpdate 상태 전이
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bootstrap/decide")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"plan_id":"plan-v35-to-v42","choice":"migrate"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);

    // The dummy DB makes the background update fail almost at once, so reading the phase here
    // raced with it (seen as 409 in step 4 under load). Wait for it, check the failure path, then
    // model an update that is still applying for the in-progress checks below.
    state.drain_update().await;
    assert_eq!(
        *state.phase.read().await,
        bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired,
        "the dummy DB update must fail into recovery"
    );
    state
        .set_applying_update(
            "plan-v35-to-v42".to_owned(),
            "migrate".to_owned(),
            "op-test".to_owned(),
        )
        .await;

    // 4. 동일 결정의 재전송은 202 Accepted (멱등)
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bootstrap/decide")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"plan_id":"plan-v35-to-v42","choice":"migrate"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::ACCEPTED);

    // 5. 진행 중 다른 choice 재전송은 409 Conflict
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bootstrap/decide")
                .header("content-type", "application/json")
                .body(Body::from(
                    r#"{"plan_id":"plan-v35-to-v42","choice":"rebuild"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::CONFLICT);
}

#[tokio::test]
async fn review_replayed_choice_must_validate_plan_id() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("library.db");
    std::fs::write(&db_path, b"dummy db content").unwrap();

    let source_id =
        dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&db_path).unwrap();
    let sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "lib-uuid-1".to_owned(),
        source_id,
        "current-plan".to_owned(),
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(dupesift_db::LATEST_VERSION),
    );
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&db_path, &sidecar).unwrap();

    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    state.set_db_path(db_path).await;
    state
        .set_awaiting_decision("current-plan".to_owned(), "review".to_owned())
        .await;
    let app = bootstrap::create_bootstrap_routes(state);
    for (plan, expected) in [
        ("current-plan", axum::http::StatusCode::ACCEPTED),
        ("stale-plan", axum::http::StatusCode::BAD_REQUEST),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/bootstrap/decide")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"plan_id":"{plan}","choice":"migrate"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "plan={plan}");
    }
}

#[tokio::test]
async fn corrupt_sidecar_causes_recovery_required_and_preserves_file() {
    let temp = tempfile::tempdir().expect("tempdir");
    let db_path = temp.path().join("dupesift.db");
    std::fs::write(&db_path, b"dummy db").expect("write db");

    let sidecar_path = dupesift_daemon::update_sidecar::sidecar_path_for(&db_path);
    std::fs::write(&sidecar_path, b"{ broken sidecar json").expect("write corrupt");

    let load_res = dupesift_daemon::update_sidecar::load_sidecar(&db_path).expect("load sidecar");
    assert!(
        matches!(
            load_res,
            dupesift_daemon::update_sidecar::SidecarLoadResult::Corrupt { .. }
        ),
        "broken json must result in Corrupt status"
    );

    // 원래 파일이 지워지지 않고 보존되었는지 검증
    assert!(
        sidecar_path.exists(),
        "corrupt sidecar must be preserved on disk"
    );

    // HTTP 상태 반영 검증
    let shutdown = dupesift_daemon::ShutdownToken::new();
    let state = bootstrap::BootstrapState::new(shutdown.clone());
    state
        .set_recovery_required("Corrupt sidecar detected".to_owned())
        .await;

    let app = bootstrap::create_bootstrap_routes(state.clone());
    let resp = app
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), axum::http::StatusCode::OK);

    let phase = *state.phase.read().await;
    assert_eq!(
        phase,
        bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired
    );
}

#[tokio::test]
async fn review_bootstrap_shutdown_honors_configured_token() {
    let temp = tempfile::tempdir().unwrap();
    let shutdown = dupesift_daemon::ShutdownToken::new();
    let bootstrap_state = bootstrap::BootstrapState::new(shutdown.clone())
        .with_api_token(Some("synthetic-review-token".to_owned()));
    let engine_status = Arc::new(tokio::sync::RwLock::new(engine::EngineStatus::default()));
    let server_state = rpc::ServerState::new_pending(
        shutdown.clone(),
        engine_status,
        Some("synthetic-review-token".to_owned()),
        temp.path().into(),
    );
    let rpc_routes = Router::new()
        .route("/api/rpc/{cmd}", axum::routing::post(rpc::handle_rpc))
        .route_layer(axum::middleware::from_fn_with_state(
            bootstrap_state.clone(),
            bootstrap::block_rpc_during_bootstrap,
        ))
        .with_state(server_state);
    // main과 같은 bootstrap/RPC 조립 및 Origin 미들웨어를 사용한다.
    let app = bootstrap::create_bootstrap_routes(bootstrap_state)
        .merge(rpc_routes)
        .layer(axum::middleware::from_fn(cors_middleware));
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bootstrap/shutdown")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        axum::http::StatusCode::UNAUTHORIZED,
        "토큰이 설정된 서버는 bootstrap 종료도 인증해야 한다"
    );
    assert!(!shutdown.is_triggered());

    // 토큰이 일치하면 종료 허용
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/bootstrap/shutdown")
                .header("authorization", "Bearer synthetic-review-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    assert!(shutdown.is_triggered());

    // state 요청도 토큰 검증
    let state_resp_unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        state_resp_unauth.status(),
        axum::http::StatusCode::UNAUTHORIZED
    );

    let state_resp_auth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap/state")
                .header("authorization", "Bearer synthetic-review-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(state_resp_auth.status(), axum::http::StatusCode::OK);
}

#[tokio::test]
async fn sidecar_applying_or_failed_holds_recovery_required_without_db_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("dupesift.db");
    // A recognized dupesift DB: identity inspection runs before the recovery record is read.
    dupesift_db::test_support::create_file_with_migrations(&db_path, &dupesift_db::MIGRATIONS[..1])
        .unwrap();
    let initial = std::fs::read(&db_path).unwrap();

    let identity =
        dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&db_path).unwrap();
    let contract = dupesift_daemon::update_sidecar::TargetContract::for_migrate(42);
    let mut sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "uuid-test-1234".to_owned(),
        identity.clone(),
        "plan-v41-v42".to_owned(),
        contract,
    );
    sidecar.phase = dupesift_daemon::update_sidecar::PHASE_APPLYING_UPDATE.to_owned();
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&db_path, &sidecar).unwrap();

    let shutdown = dupesift_daemon::ShutdownToken::new();
    let bootstrap_state = bootstrap::BootstrapState::new(shutdown.clone());

    // 실제 제품 게이트 함수 run_startup_gate 호출
    let outcome = crate::startup::run_startup_gate(&db_path, &bootstrap_state)
        .await
        .expect("startup gate run");
    assert!(
        outcome.is_none(),
        "미완료 update 시 정상 시작하지 않아야 한다"
    );

    assert_eq!(
        *bootstrap_state.phase.read().await,
        bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired
    );
    // 재시도를 막은 이유가 버튼만 숨기고 사라지지 않게 화면 메시지에 남는다.
    let message = bootstrap_state.message.read().await.clone().unwrap();
    assert!(message.contains("재시도 불가 원인:"), "{message}");
    // 번역용 code·params도 함께 실린다(한국어 message는 대체 문구).
    let response = bootstrap::create_bootstrap_routes(bootstrap_state.clone())
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(snapshot["code"], "bootstrap.update_retry_unavailable");
    assert!(snapshot["params"]["retry_reason"].is_string(), "{snapshot}");
    // DB 원본 내용 불변 검증 (무쓰기 보장)
    assert_eq!(std::fs::read(&db_path).unwrap(), initial);
}

#[tokio::test]
async fn sidecar_identity_mismatch_holds_recovery_required() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("dupesift.db");
    std::fs::write(&db_path, b"original db").unwrap();

    let old_identity =
        dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&db_path).unwrap();
    let contract = dupesift_daemon::update_sidecar::TargetContract::for_migrate(42);
    let sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "uuid-test-5678".to_owned(),
        old_identity.clone(),
        "plan-v41-v42".to_owned(),
        contract,
    );
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&db_path, &sidecar).unwrap();

    // DB 파일 외부 변조
    std::fs::write(&db_path, b"externally modified db").unwrap();

    let shutdown = dupesift_daemon::ShutdownToken::new();
    let bootstrap_state = bootstrap::BootstrapState::new(shutdown.clone());

    // 실제 제품 게이트 함수 run_startup_gate 호출
    let outcome = crate::startup::run_startup_gate(&db_path, &bootstrap_state)
        .await
        .expect("startup gate run");
    assert!(outcome.is_none());

    assert_eq!(
        *bootstrap_state.phase.read().await,
        bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired
    );
}

#[tokio::test]
async fn completed_sidecar_missing_result_identity_holds_recovery_required() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("dupesift.db");
    std::fs::write(&db_path, b"some db content").unwrap();

    let real_identity =
        dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&db_path).unwrap();

    let mut sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "uuid-completed-test".to_owned(),
        real_identity.clone(),
        "plan-v34-v35".to_owned(),
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(35),
    );
    sidecar.phase = dupesift_daemon::update_sidecar::PHASE_COMPLETED.to_owned();
    sidecar.target_result_identity = None; // 결과 식별자 누락
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&db_path, &sidecar).unwrap();

    let shutdown = dupesift_daemon::ShutdownToken::new();
    let bootstrap_state = bootstrap::BootstrapState::new(shutdown.clone());

    // 실제 제품 게이트 함수 run_startup_gate 호출
    let outcome = crate::startup::run_startup_gate(&db_path, &bootstrap_state)
        .await
        .expect("startup gate run");
    assert!(outcome.is_none());

    assert_eq!(
        *bootstrap_state.phase.read().await,
        bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired,
        "completed 사이드카의 target_result_identity 누락 시 복구 대기 상태여야 한다"
    );
}

#[tokio::test]
async fn review_gate_must_not_publish_running_before_handler_installed() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("new.db");
    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    let outcome = crate::startup::run_startup_gate(&path, &state)
        .await
        .unwrap();
    assert!(outcome.is_some());
    assert_ne!(
        *state.phase.read().await,
        bootstrap::BootstrapPhase::Running,
        "게이트 반환 시 아직 main의 handler/worker 설치 전이다"
    );
}

#[tokio::test]
async fn review_completed_incompatible_fingerprint_contract_must_block() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.db");
    drop(dupesift_db::open_file(&path).unwrap());
    let identity = dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&path).unwrap();
    let mut contract =
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(dupesift_db::LATEST_VERSION);
    contract.fingerprint_format = u32::MAX;
    let mut sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "synthetic-library".to_owned(),
        identity.clone(),
        "synthetic-plan".to_owned(),
        contract,
    );
    sidecar.phase = dupesift_daemon::update_sidecar::PHASE_COMPLETED.to_owned();
    sidecar.target_result_identity = Some(identity);
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();
    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    let outcome = crate::startup::run_startup_gate(&path, &state)
        .await
        .unwrap();
    assert!(
        outcome.is_none(),
        "미지원 지문 계약 completed 기록은 정상 시작시키면 안 된다"
    );
    assert_eq!(
        *state.phase.read().await,
        bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired
    );
}

#[tokio::test]
async fn review_completed_allows_normal_writes_and_subsequent_startups_with_matching_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.db");
    {
        let db = dupesift_db::open_file(&path).unwrap();
        let meta = dupesift_db::repo::SystemMetadataRepo::new(db.conn());
        meta.set("operation_id", "op-valid-1").unwrap();
        meta.set("library_uuid", "lib-valid-1").unwrap();
        meta.set("apply_step", "Completed").unwrap();
    }
    let identity = dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&path).unwrap();
    let contract =
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(dupesift_db::LATEST_VERSION);
    let mut sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "lib-valid-1".to_owned(),
        identity.clone(),
        "synthetic-plan".to_owned(),
        contract,
    );
    sidecar.phase = dupesift_daemon::update_sidecar::PHASE_COMPLETED.to_owned();
    sidecar.operation_id = Some("op-valid-1".to_owned());
    sidecar.apply_step = Some("Completed".to_owned());
    sidecar.target_result_identity = Some(identity);
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();

    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    let outcome = crate::startup::run_startup_gate(&path, &state)
        .await
        .unwrap();
    assert!(
        outcome.is_some(),
        "완료 계약 및 메타데이터가 일치하는 DB는 정상 기동해야 한다"
    );

    // 완료 후 정상 인덱싱/쓰기 수행
    let (db, _) = outcome.unwrap();
    db.conn()
        .execute_batch(
            "CREATE TABLE normal_indexing_test (id INTEGER); INSERT INTO normal_indexing_test VALUES (1);",
        )
        .unwrap();
    drop(db);
    // 첫 인스턴스 종료: 인스턴스 잠금도 함께 놓는다.
    drop(state);

    // 정상 쓰기로 digest가 바뀌어도 메타데이터가 유지되므로 다음 기동이 통과해야 한다
    let next_state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    let next_outcome = crate::startup::run_startup_gate(&path, &next_state)
        .await
        .unwrap();
    assert!(
        next_outcome.is_some(),
        "정상 쓰기 후 다음 기동도 메타데이터 일치 시 허용되어야 한다"
    );
}

#[tokio::test]
async fn review_completed_rejects_replaced_database_with_mismatched_metadata() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.db");
    {
        let db = dupesift_db::open_file(&path).unwrap();
        let meta = dupesift_db::repo::SystemMetadataRepo::new(db.conn());
        meta.set("operation_id", "different-op").unwrap();
        meta.set("library_uuid", "different-lib").unwrap();
        meta.set("apply_step", "Completed").unwrap();
    }
    let identity = dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&path).unwrap();
    let contract =
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(dupesift_db::LATEST_VERSION);
    let mut sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "expected-lib".to_owned(),
        identity.clone(),
        "synthetic-plan".to_owned(),
        contract,
    );
    sidecar.phase = dupesift_daemon::update_sidecar::PHASE_COMPLETED.to_owned();
    sidecar.operation_id = Some("expected-op".to_owned());
    sidecar.apply_step = Some("Completed".to_owned());
    sidecar.target_result_identity = Some(identity);
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();

    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    let outcome = crate::startup::run_startup_gate(&path, &state)
        .await
        .unwrap();
    assert!(
        outcome.is_none(),
        "메타데이터가 불일치하는 외부 교체 DB는 복구 대기로 차단되어야 한다"
    );
    assert_eq!(
        *state.phase.read().await,
        bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired
    );
}

#[tokio::test]
async fn review_completed_missing_database_must_not_create_fresh_library() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.db");
    drop(dupesift_db::open_file(&path).unwrap());
    let identity = dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&path).unwrap();
    let mut sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "synthetic-existing-library".to_owned(),
        identity.clone(),
        "synthetic-plan".to_owned(),
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(dupesift_db::LATEST_VERSION),
    );
    sidecar.phase = dupesift_daemon::update_sidecar::PHASE_COMPLETED.to_owned();
    sidecar.target_result_identity = Some(identity);
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();
    std::fs::remove_file(&path).unwrap();
    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    let outcome = crate::startup::run_startup_gate(&path, &state)
        .await
        .unwrap();
    assert!(
        outcome.is_none() && !path.exists(),
        "기존 라이브러리 완료 기록이 있는 DB 소실은 신규 생성 없이 복구 대기해야 한다"
    );
    assert_eq!(
        *state.phase.read().await,
        bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired
    );
}
#[test]
fn update_failure_reason_keeps_cause_and_hides_data_dir() {
    let dir = std::path::Path::new("/synthetic/appdata/dupesift");
    let err = dupesift_core::Error::Database(format!(
        "Pre-update backup failed: raw vacuum_into: database or disk is full ({})",
        dir.join("backups").display()
    ));
    let reason = dupesift_daemon::update_executor::public_reason(&err, &dir.join("dupesift.db"));
    assert!(reason.contains("database or disk is full"), "{reason}");
    assert!(reason.contains("<data>"), "{reason}");
    assert!(!reason.contains("/synthetic/appdata"), "{reason}");
}

#[test]
fn update_lock_cross_instance_mutual_exclusion() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("test.db");

    let lock1 = dupesift_daemon::UpdateLock::acquire(&db_path).expect("first lock");
    let lock2_res = dupesift_daemon::UpdateLock::acquire(&db_path);

    match lock2_res {
        Err(dupesift_core::Error::Busy(msg)) => {
            let msg = msg.to_string();
            assert!(
                !msg.contains(&*db_path.to_string_lossy()),
                "raw path must not be leaked in lock busy error: {msg}"
            );
        }
        other => panic!("expected Error::Busy on second acquire, got {other:?}"),
    }

    drop(lock1);
    let lock3 = dupesift_daemon::UpdateLock::acquire(&db_path).expect("lock after drop");
    drop(lock3);
}

#[test]
fn deferred_update_lock_is_taken_after_the_gate_and_refused_while_another_instance_holds_it() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("test.db");
    let slot = std::sync::Mutex::new(None);

    let other = dupesift_daemon::UpdateLock::acquire(&db_path).expect("other instance lock");
    assert!(crate::startup::ensure_update_lock(&slot, &db_path).is_err());
    assert!(slot.lock().unwrap().is_none());

    drop(other);
    crate::startup::ensure_update_lock(&slot, &db_path).expect("deferred lock");
    assert!(slot.lock().unwrap().is_some());
    assert!(
        dupesift_daemon::UpdateLock::acquire(&db_path).is_err(),
        "the deferred lock must exclude a second instance"
    );
    // Already held: a repeat call keeps the same lock.
    crate::startup::ensure_update_lock(&slot, &db_path).expect("idempotent");
}

#[tokio::test]
async fn startup_gate_takes_the_deferred_lock_before_opening_the_database() {
    let temp = tempfile::tempdir().unwrap();
    let db_path = temp.path().join("fresh.db");

    let other = dupesift_daemon::UpdateLock::acquire(&db_path).expect("other instance lock");
    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    assert!(
        crate::startup::run_startup_gate(&db_path, &state)
            .await
            .is_err(),
        "a second instance must not open the database"
    );
    assert!(!db_path.exists(), "nothing is written without the lock");
    drop(other);

    let opened = crate::startup::run_startup_gate(&db_path, &state)
        .await
        .expect("gate");
    assert!(opened.is_some());
    assert!(state.update_lock.lock().unwrap().is_some());
}
async fn review_decision_fixture_with_token(
    token: Option<&str>,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    bootstrap::BootstrapState,
    Router,
) {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.db");
    drop(dupesift_db::open_file(&path).unwrap());
    // 제품의 호환성 읽기 뒤 source identity를 확정하는 순서를 따른다.
    dupesift_db::inspect_compatibility(&path).unwrap();
    let identity = dupesift_daemon::update_sidecar::SourceIdentity::compute_stable(&path).unwrap();
    let sidecar = dupesift_daemon::update_sidecar::UpdateSidecar::new_plan(
        "synthetic-library".to_owned(),
        identity,
        "review-plan".to_owned(),
        dupesift_daemon::update_sidecar::TargetContract::for_migrate(dupesift_db::LATEST_VERSION),
    );
    dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).unwrap();
    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new())
        .with_api_token(token.map(str::to_owned));
    state.set_db_path(path.clone()).await;
    state
        .set_awaiting_decision("review-plan".to_owned(), "review".to_owned())
        .await;
    let app = bootstrap::create_bootstrap_routes(state.clone());
    (temp, path, state, app)
}

async fn review_decision_fixture() -> (
    tempfile::TempDir,
    std::path::PathBuf,
    bootstrap::BootstrapState,
    Router,
) {
    review_decision_fixture_with_token(None).await
}

fn review_decision_request(choice: &str) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/bootstrap/decide")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"plan_id":"review-plan","choice":"{choice}"}}"#
        )))
        .unwrap()
}

#[tokio::test]
async fn review_successful_decision_restarts_startup_without_process_restart() {
    let (temp, path, state, app) = review_decision_fixture().await;
    // 실제 구버전 DB와 초기 결정 대기를 시작한다.
    std::fs::remove_file(dupesift_daemon::update_sidecar::sidecar_path_for(&path)).unwrap();
    std::fs::remove_file(&path).unwrap();
    dupesift_db::test_support::create_file_with_migrations(&path, &dupesift_db::MIGRATIONS[..1])
        .unwrap();
    assert!(
        crate::startup::run_startup_gate(&path, &state)
            .await
            .unwrap()
            .is_none()
    );
    let plan = state.plan_id.read().await.clone().unwrap();
    let waiting_path = path.clone();
    let waiting_state = state.clone();
    let waiter = tokio::spawn(async move {
        crate::startup::wait_for_database(&waiting_path, &waiting_state).await
    });
    let request = Request::builder()
        .method("POST")
        .uri("/api/bootstrap/decide")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"plan_id":"{plan}","choice":"migrate"}}"#
        )))
        .unwrap();
    assert_eq!(
        app.oneshot(request).await.unwrap().status(),
        axum::http::StatusCode::ACCEPTED
    );
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
        .await
        .expect("적용 후 같은 프로세스의 시작 조정기를 깨워야 한다")
        .unwrap()
        .unwrap();
    assert!(outcome.is_some());
    assert_ne!(
        *state.phase.read().await,
        bootstrap::BootstrapPhase::Running,
        "handler 설치 전에는 Running을 공개하지 않는다"
    );
    drop(outcome);
    drop(temp);
}

/// A client that disconnects right after the `ApplyingUpdate` record is written must not leave the
/// update recorded on disk but never started.
#[tokio::test]
async fn decision_dropped_after_the_durable_record_still_starts_the_update() {
    let (temp, path, state, app) = review_decision_fixture().await;
    let applying_on_disk = || {
        matches!(
            dupesift_daemon::update_sidecar::load_sidecar(&path),
            Ok(dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(s))
                if s.phase == dupesift_daemon::update_sidecar::PHASE_APPLYING_UPDATE
        )
    };
    let mut request = Box::pin(app.oneshot(review_decision_request("migrate")));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    // Poll the request only while the record is not yet on disk, and drop it as soon as it is:
    // the next poll is where the handler would register the executor.
    loop {
        let polled = tokio::time::timeout(std::time::Duration::ZERO, &mut request).await;
        if polled.is_ok() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        if applying_on_disk() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "decision never reached the record"
        );
    }
    drop(request);

    tokio::time::timeout(std::time::Duration::from_secs(5), state.wait_for_update())
        .await
        .expect("the recorded update must run after the request is dropped");
    assert!(
        !matches!(
            *state.phase.read().await,
            bootstrap::BootstrapPhase::UpdateDecisionRecoveryRequired
                | bootstrap::BootstrapPhase::UpdateFailed
        ),
        "a dropped request must not push the library into recovery"
    );
    drop(temp);
}

#[cfg(windows)]
#[tokio::test]
async fn review_persistence_error_must_not_accept_decision() {
    let (_temp, path, _state, app) = review_decision_fixture().await;
    let sidecar_path = dupesift_daemon::update_sidecar::sidecar_path_for(&path);
    let original_permissions = std::fs::metadata(&sidecar_path).unwrap().permissions();
    let mut readonly = original_permissions.clone();
    readonly.set_readonly(true);
    std::fs::set_permissions(&sidecar_path, readonly).unwrap();
    let sidecar = match dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap() {
        dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(s) => *s,
        _ => panic!("유효한 sidecar가 필요하다"),
    };
    assert!(dupesift_daemon::update_sidecar::write_sidecar_atomic(&path, &sidecar).is_err());
    let response = app
        .oneshot(review_decision_request("migrate"))
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    std::fs::set_permissions(&sidecar_path, original_permissions).unwrap();
    assert_eq!(
        response.status(),
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "sidecar 영속 기록 실패는 접수 성공이 아니다"
    );
}

#[tokio::test]
async fn review_shutdown_rejects_decision_without_starting_operation() {
    let (_temp, path, state, app) = review_decision_fixture().await;
    let sidecar_path = dupesift_daemon::update_sidecar::sidecar_path_for(&path);
    let before = std::fs::read(&sidecar_path).unwrap();
    state.shutdown.trigger();
    let response = app
        .oneshot(review_decision_request("migrate"))
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(std::fs::read(&sidecar_path).unwrap(), before);
}

#[tokio::test]
async fn review_shutdown_drain_waits_for_accepted_blocking_operation() {
    let (_temp, path, state, app) = review_decision_fixture().await;
    assert_eq!(
        app.oneshot(review_decision_request("migrate"))
            .await
            .unwrap()
            .status(),
        axum::http::StatusCode::ACCEPTED
    );
    state.shutdown.trigger();
    state.drain_update().await;
    let dupesift_daemon::update_sidecar::SidecarLoadResult::Valid(sidecar) =
        dupesift_daemon::update_sidecar::load_sidecar(&path).unwrap()
    else {
        panic!("sidecar");
    };
    assert_eq!(
        sidecar.phase,
        dupesift_daemon::update_sidecar::PHASE_COMPLETED,
        "동기 적용 작업이 끝나기 전에 종료 drain이 끝나면 안 된다: {:?}",
        state.message.read().await
    );
}

#[tokio::test]
async fn review_concurrent_different_choices_accept_exactly_one() {
    let (_temp, _path, state, app) = review_decision_fixture().await;
    let (left, right) = tokio::join!(
        app.clone().oneshot(review_decision_request("migrate")),
        app.oneshot(review_decision_request("rebuild"))
    );
    let statuses = [left.unwrap().status(), right.unwrap().status()];
    // Wait for the accepted choice's task itself, not a fixed delay, before the fixture drops.
    state.drain_update().await;
    assert_eq!(
        statuses
            .iter()
            .filter(|s| **s == axum::http::StatusCode::ACCEPTED)
            .count(),
        1,
        "동시 다른 선택은 하나만 접수해야 한다: {statuses:?}"
    );
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn format_3_db_requires_rebuild_gate_rejects_migrate_and_reindexes() {
    let (temp, path, state, app) = review_decision_fixture().await;
    std::fs::remove_file(dupesift_daemon::update_sidecar::sidecar_path_for(&path)).unwrap();
    std::fs::remove_file(&path).unwrap();

    // Seed a LATEST_VERSION DB written under previous FORMAT_VERSION = 3.
    {
        let db = dupesift_db::open_file(&path).unwrap();
        dupesift_db::repo::SystemMetadataRepo::new(db.conn())
            .set(dupesift_daemon::fingerprint_profile::PROFILE_KEY, "3")
            .unwrap();
        dupesift_db::repo::SystemMetadataRepo::new(db.conn())
            .set(
                dupesift_daemon::path_profile::PROFILE_KEY,
                &dupesift_daemon::path_profile::FORMAT_VERSION.to_string(),
            )
            .unwrap();
        let file_id = dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: dupesift_core::NormalizedPath::new("/synthetic/format3-clip.mp4"),
                ..Default::default()
            })
            .unwrap();
        // Valid empty DPSF v3 Tier-1 envelope (magic "DPSF", version 3, kind 1).
        let blob = vec![
            0x44, 0x50, 0x53, 0x46, 0x03, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        dupesift_db::repo::FingerprintsRepo::new(db.conn())
            .upsert(&dupesift_db::repo::Fingerprint {
                file_id,
                tier1_global: blob,
                tier2_temporal: None,
                format_version: 3,
                created_at: 100,
            })
            .unwrap();
    }

    assert!(
        crate::startup::run_startup_gate(&path, &state)
            .await
            .unwrap()
            .is_none(),
        "format 3 DB must block normal startup behind the rebuild gate"
    );
    assert_eq!(
        *state.phase.read().await,
        bootstrap::BootstrapPhase::AwaitingUpdateDecision
    );
    let plan = state.plan_id.read().await.clone().expect("rebuild plan_id");
    let expected = format!(
        "{}v{}-schema",
        dupesift_daemon::fingerprint_profile::PLAN_PREFIX,
        dupesift_daemon::update_sidecar::TargetContract::current_fingerprint_format()
    );
    assert!(
        plan.starts_with(&expected),
        "unexpected rebuild plan_id: {plan}"
    );

    // Migrate must be rejected for fingerprint profile rebuild plans.
    let migrate_req = Request::builder()
        .method("POST")
        .uri("/api/bootstrap/decide")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"plan_id":"{plan}","choice":"migrate"}}"#
        )))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(migrate_req).await.unwrap().status(),
        axum::http::StatusCode::BAD_REQUEST
    );

    // Approving rebuild clears stale format-3 fingerprints and stamps the active profile.
    let waiting_path = path.clone();
    let waiting_state = state.clone();
    let waiter = tokio::spawn(async move {
        crate::startup::wait_for_database(&waiting_path, &waiting_state).await
    });
    let rebuild_req = Request::builder()
        .method("POST")
        .uri("/api/bootstrap/decide")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"plan_id":"{plan}","choice":"rebuild"}}"#
        )))
        .unwrap();
    assert_eq!(
        app.oneshot(rebuild_req).await.unwrap().status(),
        axum::http::StatusCode::ACCEPTED
    );

    let (rebuilt_db, _) = tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
        .await
        .expect("rebuild must wake startup gate")
        .unwrap()
        .unwrap()
        .expect("rebuilt db");
    assert_eq!(
        dupesift_db::repo::SystemMetadataRepo::new(rebuilt_db.conn())
            .get(dupesift_daemon::fingerprint_profile::PROFILE_KEY)
            .unwrap()
            .as_deref(),
        Some(
            dupesift_daemon::update_sidecar::TargetContract::current_fingerprint_format()
                .to_string()
                .as_str()
        )
    );
    assert!(
        !dupesift_daemon::fingerprint_profile::requires_rebuild(rebuilt_db.conn()).unwrap(),
        "rebuilt DB must satisfy format 6 profile"
    );
    assert!(
        !dupesift_daemon::path_profile::requires_rebuild(rebuilt_db.conn()).unwrap(),
        "rebuilt DB must satisfy path identity profile"
    );
    assert!(
        dupesift_db::repo::FingerprintsRepo::new(rebuilt_db.conn())
            .list_active_tier1()
            .unwrap()
            .is_empty(),
        "old format-3 fingerprints must be cleared for clean re-indexing"
    );
    drop(rebuilt_db);
    drop(temp);
}

#[cfg(unix)]
#[tokio::test]
async fn legacy_linux_path_rows_require_rebuild_only_plan() {
    let (temp, path, state, app) = review_decision_fixture().await;
    std::fs::remove_file(dupesift_daemon::update_sidecar::sidecar_path_for(&path)).unwrap();
    {
        let db = dupesift_db::open_file(&path).unwrap();
        dupesift_db::repo::FilesRepo::new(db.conn())
            .insert(&dupesift_db::repo::NewFile {
                path: dupesift_core::NormalizedPath::new("/synthetic/legacy-path.mp4"),
                ..Default::default()
            })
            .unwrap();
    }

    assert!(
        crate::startup::run_startup_gate(&path, &state)
            .await
            .unwrap()
            .is_none()
    );
    let plan = state
        .plan_id
        .read()
        .await
        .clone()
        .expect("path rebuild plan");
    assert!(
        dupesift_daemon::path_profile::is_rebuild_plan(&plan),
        "unexpected path plan: {plan}"
    );

    let migrate = Request::builder()
        .method("POST")
        .uri("/api/bootstrap/decide")
        .header("content-type", "application/json")
        .body(Body::from(format!(
            r#"{{"plan_id":"{plan}","choice":"migrate"}}"#
        )))
        .unwrap();
    let rejected = app.oneshot(migrate).await.unwrap();
    assert_eq!(rejected.status(), axum::http::StatusCode::BAD_REQUEST);
    let bytes = axum::body::to_bytes(rejected.into_body(), usize::MAX)
        .await
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["code"], "bootstrap.rebuild_required");
    assert_eq!(body["params"]["choice"], "migrate");
    drop(temp);
}

async fn post_location(
    state: &bootstrap::BootstrapState,
    action: &str,
    path: &std::path::Path,
) -> (axum::http::StatusCode, serde_json::Value) {
    let response = bootstrap::create_bootstrap_routes(state.clone())
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/bootstrap/db-location/{action}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    serde_json::json!({ "path": path.to_string_lossy() }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

fn location_state(
    data_dir: &std::path::Path,
    source: dupesift_daemon::settings::DbPathSource,
) -> bootstrap::BootstrapState {
    bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new())
        .with_db_location(data_dir.join("foreign.db"), source)
        .with_data_dir(data_dir.to_path_buf())
}

#[tokio::test]
async fn db_location_select_saves_a_new_folder_for_the_next_start() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let library = temp.path().join("library");
    std::fs::create_dir_all(&library).unwrap();
    let state = location_state(&data_dir, dupesift_daemon::settings::DbPathSource::Default);

    let (status, inspected) = post_location(&state, "inspect", &library).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(inspected["code"], "db_location.new");
    assert_eq!(inspected["selectable"], true);
    assert!(
        !data_dir.exists(),
        "inspection must not write the saved location"
    );

    let (status, selected) = post_location(&state, "select", &library).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{selected}");
    assert_eq!(selected["restart_required"], true);
    let expected = library.join(dupesift_daemon::db_location::DB_FILE_NAME);
    assert_eq!(
        dupesift_daemon::settings::saved_db_location(&data_dir),
        Some(expected.clone())
    );
    assert!(
        !expected.exists(),
        "the database is created at the next start"
    );
}

#[tokio::test]
async fn db_location_select_refuses_foreign_files_and_env_override() {
    let temp = tempfile::tempdir().unwrap();
    let data_dir = temp.path().join("data");
    let foreign = temp.path().join("other.db");
    std::fs::write(&foreign, b"not a dupesift library").unwrap();

    let state = location_state(&data_dir, dupesift_daemon::settings::DbPathSource::Default);
    let (status, body) = post_location(&state, "select", &foreign).await;
    assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "db_location.foreign");
    assert_eq!(std::fs::read(&foreign).unwrap(), b"not a dupesift library");

    let env_state = location_state(&data_dir, dupesift_daemon::settings::DbPathSource::Env);
    let (status, body) = post_location(&env_state, "select", temp.path()).await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    assert_eq!(body["code"], "db_location.env_override");
    assert_eq!(
        dupesift_daemon::settings::saved_db_location(&data_dir),
        None
    );
}

#[tokio::test]
async fn bootstrap_state_reports_the_database_location_source() {
    let temp = tempfile::tempdir().unwrap();
    let state = location_state(temp.path(), dupesift_daemon::settings::DbPathSource::Env);
    let response = bootstrap::create_bootstrap_routes(state)
        .oneshot(
            Request::builder()
                .uri("/api/bootstrap/state")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(snapshot["db_location"]["source"], "env");
    assert_eq!(
        snapshot["db_location"]["path"],
        temp.path().join("foreign.db").to_string_lossy().as_ref()
    );
}

fn synthetic_root(name: &str) -> String {
    if cfg!(windows) {
        format!("C:\\synthetic\\{name}")
    } else {
        format!("/synthetic/{name}")
    }
}

async fn call(
    state: &bootstrap::BootstrapState,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (axum::http::StatusCode, serde_json::Value) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json")
        .body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))
        .unwrap();
    let response = bootstrap::create_bootstrap_routes(state.clone())
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&bytes).unwrap_or_default())
}

/// List, preview and request a restore over the bootstrap routes; the next start applies it.
#[tokio::test]
async fn backup_restore_is_recorded_by_the_routes_and_applied_by_the_next_start() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("library.db");
    let save = |db: &dupesift_db::Database, names: &[&str]| {
        let settings = dupesift_ipc::DaemonSettings {
            scan_folders: names.iter().map(|n| synthetic_root(n)).collect(),
            ..Default::default()
        };
        dupesift_daemon::settings::save(db, &settings).unwrap();
    };
    {
        let db = dupesift_db::prepare_file(&path).unwrap();
        save(&db, &["a"]);
    }
    let backup = dupesift_daemon::backup::snapshot_file_into(
        &path,
        dupesift_db::LATEST_VERSION,
        &dupesift_daemon::backup::dir_for(&path),
        1_700_000_000,
    )
    .unwrap();
    let name = backup.file_name().unwrap().to_str().unwrap().to_owned();
    {
        let db = dupesift_db::prepare_file(&path).unwrap();
        save(&db, &["a", "b"]);
    }

    let state = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    state.set_db_path(path.clone()).await;
    let (status, list) = call(&state, "GET", "/api/bootstrap/backups", None).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(list["backups"][0]["name"], name.as_str());
    assert_eq!(list["backups"][0]["kind"], "after_delete");
    assert!(list["pending_restore"].is_null());

    let (status, preview) = call(
        &state,
        "POST",
        "/api/bootstrap/backups/preview",
        Some(serde_json::json!({ "name": name })),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(preview["folders_removed"][0], synthetic_root("b").as_str());
    assert!(preview["refusal"].is_null());

    let (status, refused) = call(
        &state,
        "POST",
        "/api/bootstrap/backups/restore",
        Some(serde_json::json!({ "name": "../library.db" })),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    assert_eq!(refused["code"], "restore.backup_not_found");

    let (status, accepted) = call(
        &state,
        "POST",
        "/api/bootstrap/backups/restore",
        Some(serde_json::json!({ "name": name })),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(accepted["restart_required"], true);
    let (_, list) = call(&state, "GET", "/api/bootstrap/backups", None).await;
    assert_eq!(list["pending_restore"]["name"], name.as_str());

    let restarted = bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new());
    let (db, settings) = crate::startup::run_startup_gate(&path, &restarted)
        .await
        .unwrap()
        .expect("restored database opens");
    drop(db);
    assert_eq!(settings.scan_folders, vec![synthetic_root("a")]);
    let (_, list) = call(&restarted, "GET", "/api/bootstrap/backups", None).await;
    assert!(list["pending_restore"].is_null());
    assert_eq!(list["last_restore"]["ok"], true);
    let before = list["last_restore"]["before_restore"].as_str().unwrap();
    assert!(
        list["backups"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["name"] == before && b["kind"] == "before_restore")
    );
}
