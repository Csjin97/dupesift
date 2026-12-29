use axum::Router;
use dupesift_core::Result;
use dupesift_daemon::{DaemonConfig, ScanExecutor, ShutdownToken, priority};
use dupesift_parser::fallback::FfmpegBinaries;
use std::sync::{Arc, Mutex};
use tracing_subscriber::prelude::*;

mod assets;
mod auth;
#[cfg(test)]
mod auth_tests;
mod backups;
mod bootstrap;
#[cfg(test)]
mod bootstrap_tests;
mod browser;
mod config;
mod engine;
mod rpc;
mod startup;
mod tray;

use config::ServerConfig;
use engine::{build_request_handler, scan_roots, spawn_background_daemon, spawn_watcher};

#[tokio::main]
#[allow(clippy::too_many_lines)]
async fn main() -> Result<()> {
    // GPU 추론 격리 검사 자식 프로세스: 서버를 띄우지 않고 검사 결과만 종료 코드로 돌려준다.
    if let Some(code) = dupesift_daemon::precise::gpu_probe::run_child_if_requested() {
        std::process::exit(code);
    }
    // 1. 로깅 시스템 초기화
    let parsed_env =
        dupesift_daemon::logctl::ParsedEnvFilter::parse(std::env::var("RUST_LOG").ok().as_deref());
    let env_invalid = parsed_env.env_invalid();
    build_log_subscriber(parsed_env).init();
    if env_invalid {
        tracing::warn!("invalid RUST_LOG filter syntax; falling back to default log level");
    }

    // 2. 서버 및 환경 설정 로드
    let server_cfg = ServerConfig::from_env();
    if let Err(err) = server_cfg.validate() {
        tracing::error!(error = %err, "Server configuration validation failed. Aborting startup.");
        eprintln!("[FATAL] {err}");
        std::process::exit(1);
    }

    // 인스턴스 독점 잠금 확보 (<db_path>.update.lock)
    // 호환성 복구 때문에 미룬 잠금은 시작 게이트가 DB를 열기 직전에 채운다(`BootstrapState::update_lock`).
    let initial_update_lock = match startup::acquire_update_lock(&server_cfg.db_path) {
        Ok(Some(lock)) => {
            tracing::info!(
                lock_path = %dupesift_daemon::redact::redact_fs_path(lock.path()),
                "acquired exclusive database update lock"
            );
            Some(lock)
        }
        Ok(None) => {
            tracing::info!(
                db = %dupesift_daemon::redact::redact_fs_path(&server_cfg.db_path),
                "continuing without update lock for database compatibility recovery"
            );
            None
        }
        Err(err) => {
            tracing::error!(error = %err, "failed to acquire database lock; another instance may be running");
            eprintln!(
                "[FATAL] Could not acquire exclusive lock for {}: {err}",
                dupesift_daemon::redact::redact_fs_path(&server_cfg.db_path)
            );
            std::process::exit(1);
        }
    };

    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        db = %dupesift_daemon::redact::redact_fs_path(&server_cfg.db_path),
        host = %server_cfg.host,
        port = server_cfg.port,
        auth_required = server_cfg.api_token.is_some(),
        "starting dupesift web server & indexing engine"
    );

    let engine_status = Arc::new(tokio::sync::RwLock::new(engine::EngineStatus::default()));

    let shutdown = ShutdownToken::new();

    // OS 종료 시그널 핸들러 등록
    dupesift_daemon::install_signal_handlers(shutdown.clone());

    let mut daemon_cfg = DaemonConfig::default();
    let ffmpeg = FfmpegBinaries::resolve();
    match &ffmpeg {
        Ok(bins) => tracing::info!(
            ffmpeg = %dupesift_daemon::redact::redact_fs_path(bins.ffmpeg()),
            ffprobe = %dupesift_daemon::redact::redact_fs_path(bins.ffprobe()),
            "ffmpeg binaries resolved",
        ),
        Err(err) => tracing::warn!(
            error = %err,
            "ffmpeg not found; indexing disabled (set DUPESIFT_FFMPEG_DIR or PATH)",
        ),
    }

    let base_media_dir = server_cfg.base_media_dir();
    tracing::info!(
        base_media_dir = %dupesift_daemon::redact::redact_fs_path(&base_media_dir),
        "media library base directory configured"
    );

    // 1. Bootstrap 및 초기 ServerState 준비
    let trusted_proxies =
        auth::TrustedProxies::from_environment(server_cfg.trusted_proxies.as_deref())
            .map_err(dupesift_core::Error::Unsupported)?;
    let auth_state =
        auth::AuthState::new(server_cfg.api_token.clone()).with_trusted_proxies(trusted_proxies);
    let bootstrap_state = bootstrap::BootstrapState::new(shutdown.clone())
        .with_engine_status(Arc::clone(&engine_status))
        .with_auth(auth_state.clone())
        .with_update_lock(initial_update_lock)
        .with_db_location(server_cfg.db_path.clone(), server_cfg.db_path_source);
    let server_state = rpc::ServerState::new_pending(
        shutdown.clone(),
        Arc::clone(&engine_status),
        auth_state.clone(),
        base_media_dir.clone(),
    );
    let bootstrap_state = bootstrap_state.with_handler_slot(Arc::clone(&server_state.handler));

    // 2. HTTP 라우터 구성 (Bootstrap 라우트 + 보호된 RPC 라우트)
    let server_for_shutdown = server_state.clone();

    let bootstrap_routes = bootstrap::create_bootstrap_routes(bootstrap_state.clone());
    let rpc_routes = Router::new()
        .route("/api/rpc/{cmd}", axum::routing::post(rpc::handle_rpc))
        .route(
            "/api/thumbnail/{file_id}",
            axum::routing::get(rpc::handle_thumbnail_binary),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            bootstrap_state.clone(),
            bootstrap::block_rpc_during_bootstrap,
        ))
        .with_state(server_state.clone());

    let app = bootstrap_routes
        .merge(rpc_routes)
        .fallback(assets::serve_static)
        .layer(axum::middleware::from_fn_with_state(
            auth_state,
            auth::guard_requests,
        ))
        .layer(axum::middleware::from_fn(cors_middleware));

    let bind_addr = server_cfg.bind_addr();
    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;

    let target_url = server_cfg.display_url();
    tracing::info!(
        addr = %bind_addr,
        "dupesift Web UI is ready! Open in your browser: {target_url}"
    );

    // 3. 시스템 트레이 아이콘 백그라운드 구동 (Windows 알림 영역)
    if server_cfg.show_tray {
        tray::spawn_tray(&target_url, shutdown.clone());
    } else {
        tracing::info!("Tray icon disabled by environment configuration");
    }

    // 4. 기본 브라우저 자동 실행
    if server_cfg.should_open_browser {
        browser::spawn_browser(target_url);
    }

    // 5. HTTP 서버 백그라운드 태스크 기동
    let shutdown_signal = shutdown.clone();
    let engine_for_shutdown = Arc::clone(&engine_status);

    let server_task = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            shutdown_signal.cancelled().await;
            tracing::debug!("shutdown signal received; draining HTTP listener");
            server_for_shutdown.close_request_semaphores();
            let mut st = engine_for_shutdown.write().await;
            st.state = engine::EngineState::ShuttingDown;
        })
        .await
    });

    // 6. 비변경 읽기 전용 검사 및 엔진 기동 백그라운드 태스크
    let startup_bootstrap = bootstrap_state.clone();
    let startup_server_state = server_state.clone();
    let startup_shutdown = shutdown.clone();
    let startup_engine_status = Arc::clone(&engine_status);
    let startup_db_path = server_cfg.db_path.clone();

    let startup_task = tokio::spawn(async move {
        // The Chromaprint muxer probe spawns FFmpeg (160-380 ms measured): run it beside the
        // database open instead of on the engine-ready path.
        let runtime_probe = ffmpeg.as_ref().ok().cloned().map(|bins| {
            tokio::task::spawn_blocking(move || {
                dupesift_daemon::precise::probe_runtime_metadata(&bins)
            })
        });
        let (db, settings) =
            match startup::wait_for_database(&startup_db_path, &startup_bootstrap).await {
                Ok(Some(pair)) => pair,
                Ok(None) => return,
                Err(err) => {
                    tracing::error!(error = %err, "Startup gate failed");
                    startup_bootstrap
                        .set_recovery_required(format!("Startup gate error: {err}"))
                        .await;
                    return;
                }
            };

        if let Err(err) = dupesift_daemon::logctl::apply_saved_level(settings.log_level) {
            tracing::warn!(error = %err, "failed to apply saved log level at startup");
        }

        let throttle_control = Arc::new(dupesift_daemon::ThrottleControl::default());
        throttle_control.set_level(settings.cpu_throttle);
        throttle_control.set_idle_workers(dupesift_daemon::settings::clamp_idle_workers(
            settings.idle_worker_count,
        ));
        throttle_control.set_io_budget_cap(dupesift_daemon::storage::detect_io_budget_cap(
            &settings.scan_folders,
        ));
        throttle_control.set_indexing_enabled(settings.indexing_enabled);
        daemon_cfg.throttle_control = Arc::clone(&throttle_control);

        let run_controller = Arc::new(dupesift_daemon::RunController::new_idle(Arc::clone(
            &throttle_control,
        )));
        daemon_cfg.run_controller = Arc::clone(&run_controller);

        if !throttle_control.is_max_performance()
            && let Err(err) = priority::lower_process_priority()
        {
            tracing::warn!(
                error = %err,
                "could not lower process priority; running at normal priority"
            );
        }

        let thumbnail_ffmpeg = ffmpeg.as_ref().ok().cloned();
        let thumbnails = Arc::new(
            dupesift_daemon::ThumbnailProvider::new(
                dupesift_daemon::thumbnails::cache_dir(),
                thumbnail_ffmpeg,
            )
            .with_throttle_control(Arc::clone(&throttle_control)),
        );

        let scan_executor = ScanExecutor::spawn(
            startup_db_path.clone(),
            daemon_cfg.kind.clone(),
            startup_shutdown.clone(),
            Arc::clone(&daemon_cfg.scan_pass),
        );

        let handler_db = Arc::new(Mutex::new(db));
        let req_handler = build_request_handler(
            handler_db,
            &startup_db_path,
            startup_shutdown.clone(),
            daemon_cfg.kind.clone(),
            Arc::clone(&thumbnails),
            Arc::clone(&throttle_control),
            scan_executor.clone(),
            Arc::clone(&run_controller),
            dupesift_daemon::backup::dir_for(&startup_db_path),
        );

        let watch_roots = scan_roots(settings.scan_folders.clone());
        let watcher_handle = spawn_watcher(
            &startup_db_path,
            &watch_roots,
            &daemon_cfg.kind,
            &settings.exclude_rules,
            startup_shutdown.clone(),
            Arc::clone(&throttle_control),
            scan_executor.clone(),
        );
        if !watch_roots.is_empty() {
            scan_executor.submit(watch_roots, settings.exclude_rules.clone());
        }

        // Learned analysis now runs inside the unified indexer + post-indexing matching stage.
        // Probe FFmpeg Chromaprint support and model manifest once at startup.
        throttle_control.set_precise_scan(settings.learned_analysis_enabled);
        throttle_control.apply_acceleration_settings(&settings);
        if let Some(probe) = runtime_probe {
            match probe.await {
                Ok(metadata) => metadata.apply(&throttle_control),
                Err(error) => tracing::warn!(%error, "learned analysis runtime probe failed"),
            }
        }

        let daemon_handle = spawn_background_daemon(
            daemon_cfg,
            startup_db_path.clone(),
            ffmpeg,
            &settings,
            startup_shutdown.clone(),
            Arc::clone(&throttle_control),
            Arc::clone(&thumbnails),
            Arc::clone(&startup_engine_status),
        );

        startup_server_state.set_handler(req_handler).await;
        startup_bootstrap.set_running().await;
        tracing::info!("indexing engine ready");

        startup_shutdown.cancelled().await;
        let _ = daemon_handle.await;
        if let Some(wh) = watcher_handle {
            let _ = wh.await;
        }
        // 폴더 탐색 스레드도 같은 종료 대기(drain) 안에서 진행 중인 큐 기록을 끝내게 한다.
        let _ = tokio::task::spawn_blocking(move || scan_executor.join()).await;
    });

    // 7. 정상 서비스 유지: 외부 종료 신호(또는 서버 조기 종료)가 올 때까지 대기
    wait_and_drain(
        server_task,
        startup_task,
        &shutdown,
        std::time::Duration::from_secs(10),
    )
    .await;

    // 동기 DB 적용은 HTTP drain 타임아웃으로 중단되지 않는다. 이 동안 인스턴스 잠금을 유지한다.
    bootstrap_state.drain_update().await;
    // Release the request handler's connections, then write the WAL back so the database file
    // alone holds the library after a clean stop (backups and restores copy that file).
    let handler = server_state.handler.write().await.take();
    if let Some(handler) = handler {
        let others = std::sync::Arc::strong_count(&handler) - 1;
        drop(handler);
        tracing::info!(others, "request handler released");
    }
    let exit_db = server_cfg.db_path.clone();
    match tokio::task::spawn_blocking(move || dupesift_db::checkpoint_on_exit(&exit_db)).await {
        Ok(Ok(Some(done))) => tracing::info!(?done, "database checkpointed on exit"),
        Ok(Ok(None)) => {}
        Ok(Err(err)) => tracing::warn!(error = %err, "exit checkpoint failed; the WAL is kept"),
        Err(err) => tracing::warn!(error = %err, "exit checkpoint task failed"),
    }
    tracing::info!("server stopped");
    Ok(())
}

/// Waits until the HTTP server task ends or shutdown is signalled, then drains the server and
/// startup tasks within `drain_timeout`. The server task is awaited at most once: when it already
/// finished inside the select, awaiting its `JoinHandle` again panics ("polled after completion").
async fn wait_and_drain(
    mut server_task: tokio::task::JoinHandle<std::io::Result<()>>,
    startup_task: tokio::task::JoinHandle<()>,
    shutdown: &ShutdownToken,
    drain_timeout: std::time::Duration,
) {
    let mut server_finished = false;
    tokio::select! {
        server_res = &mut server_task => {
            server_finished = true;
            match server_res {
                Ok(Ok(())) => tracing::debug!("HTTP server exited"),
                Ok(Err(err)) => tracing::error!(error = %err, "HTTP server listener failed"),
                Err(err) => tracing::error!(error = %err, "HTTP server task panicked or aborted"),
            }
            shutdown.trigger();
        }
        () = shutdown.cancelled() => {
            tracing::info!("shutting down (10s drain timeout)");
        }
    }

    // 종료 신호 수신 시점부터 타임아웃 측정
    let shutdown_sequence = async move {
        if !server_finished {
            if let Err(err) = server_task.await {
                tracing::warn!(error = %err, "HTTP server task finished with join error");
            } else {
                tracing::debug!("HTTP listener stopped");
            }
        }
        if let Err(err) = startup_task.await {
            tracing::warn!(error = %err, "Startup task finished with join error");
        }
    };

    match tokio::time::timeout(drain_timeout, shutdown_sequence).await {
        Ok(()) => {
            tracing::debug!("background tasks stopped");
        }
        Err(_timeout) => {
            tracing::warn!("shutdown drain timed out; cancelling remaining tasks");
        }
    }
}

/// Builds the server's tracing subscriber and installs the runtime log-level controller.
fn build_log_subscriber(
    parsed_env: dupesift_daemon::logctl::ParsedEnvFilter,
) -> impl tracing::Subscriber + Send + Sync + 'static {
    let (filter_layer, control) = dupesift_daemon::logctl::LogControl::new(parsed_env);
    dupesift_daemon::logctl::install_control(control);
    // Recent events (same level filter as the console) for the diagnostic export.
    let diagnostic_log = dupesift_daemon::LogBuffer::new(DIAGNOSTIC_LOG_EVENTS);
    dupesift_daemon::diagnostics::install_log_buffer(diagnostic_log.clone());
    tracing_subscriber::registry()
        .with(filter_layer)
        .with(tracing_subscriber::fmt::layer())
        .with(diagnostic_log.layer())
}

/// Events kept in memory for the diagnostic export (about a few MB at most, estimate).
const DIAGNOSTIC_LOG_EVENTS: usize = 8192;
static CUSTOM_ORIGINS: std::sync::LazyLock<Option<String>> =
    std::sync::LazyLock::new(|| std::env::var("DUPESIFT_ALLOWED_ORIGINS").ok());

/// 웹 브라우저 API 호출을 위한 CORS 미들웨어 (와일드카드 '*' 배제 및 오리진 검증)
async fn cors_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{HeaderValue, Method, StatusCode, header};
    use axum::response::IntoResponse;

    let origin_header = req.headers().get(header::ORIGIN).cloned();
    let host_header = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(str::trim);

    let is_allowed_origin =
        |origin: &str| is_allowed_origin(origin, host_header, CUSTOM_ORIGINS.as_deref());

    if let Some(ref orig_val) = origin_header {
        let is_allowed = orig_val.to_str().map(&is_allowed_origin).unwrap_or(false);

        if !is_allowed {
            tracing::warn!(origin = ?orig_val, "blocked unauthorized cross-origin request");
            return add_response_security_headers(StatusCode::FORBIDDEN.into_response());
        }

        if req.method() == Method::OPTIONS {
            return add_response_security_headers(
                axum::response::Response::builder()
                    .status(StatusCode::NO_CONTENT)
                    .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, orig_val.clone())
                    .header(
                        header::ACCESS_CONTROL_ALLOW_METHODS,
                        "GET, POST, OPTIONS, PUT, DELETE",
                    )
                    .header(
                        header::ACCESS_CONTROL_ALLOW_HEADERS,
                        "Content-Type, Authorization, X-dupesift-Request",
                    )
                    .header(header::ACCESS_CONTROL_ALLOW_CREDENTIALS, "true")
                    .header(header::ACCESS_CONTROL_MAX_AGE, "86400")
                    .body(axum::body::Body::empty())
                    .unwrap_or_else(|_| StatusCode::NO_CONTENT.into_response()),
            );
        }
    } else if req.method() == Method::OPTIONS {
        return add_response_security_headers(StatusCode::FORBIDDEN.into_response());
    }

    let mut resp = next.run(req).await;
    if let Some(orig_val) = origin_header {
        resp.headers_mut()
            .insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, orig_val);
        resp.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            HeaderValue::from_static("Content-Type, Authorization, X-dupesift-Request"),
        );
        resp.headers_mut().insert(
            header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
            HeaderValue::from_static("true"),
        );
    }
    add_response_security_headers(resp)
}

fn add_response_security_headers(
    mut response: axum::response::Response,
) -> axum::response::Response {
    use axum::http::HeaderValue;

    response
        .headers_mut()
        .append(axum::http::header::VARY, HeaderValue::from_static("Origin"));
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    response.headers_mut().insert(
        axum::http::header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    response.headers_mut().insert(
        axum::http::header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    response
}

fn is_allowed_origin(
    origin: &str,
    host_header: Option<&str>,
    custom_origins: Option<&str>,
) -> bool {
    let origin = origin.trim();

    // Host 헤더만 보고 임의의 DNS 이름을 same-origin으로 신뢰하면 DNS rebinding으로
    // loopback 서버에 접근할 수 있다. 자동 허용은 IP literal 또는 localhost에 한정한다.
    if let Some(host) = host_header
        && (origin == format!("http://{host}") || origin == format!("https://{host}"))
        && let Ok(uri) = origin.parse::<axum::http::Uri>()
        && let Some(authority) = uri.authority()
    {
        let hostname = authority
            .host()
            .trim_start_matches('[')
            .trim_end_matches(']');
        if hostname.eq_ignore_ascii_case("localhost")
            || hostname.parse::<std::net::IpAddr>().is_ok()
        {
            return true;
        }
    }

    // 역방향 프록시나 사용자 지정 DNS 이름은 출처 전체를 명시적으로 등록한다.
    // 와일드카드는 CORS 자격 증명 요청을 임의 출처에 노출할 수 있어 허용하지 않는다.
    custom_origins.is_some_and(|configured| {
        configured.split(',').map(str::trim).any(|allowed| {
            !allowed.is_empty()
                && allowed != "*"
                && (origin == allowed
                    || origin.trim_end_matches('/') == allowed.trim_end_matches('/'))
        })
    })
}

#[cfg(test)]
mod origin_tests {
    use super::{cors_middleware, is_allowed_origin};
    use axum::{Router, http::Request, routing::get};
    use tower::ServiceExt;

    #[tokio::test]
    async fn cors_responses_include_origin_vary_and_security_headers() {
        let app = Router::new()
            .route("/", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn(cors_middleware));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("host", "127.0.0.1:8080")
                    .header("origin", "http://127.0.0.1:8080")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let vary = response
            .headers()
            .get_all(axum::http::header::VARY)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>();
        assert!(vary.iter().any(|value| value.contains("Origin")));
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        assert_eq!(response.headers()["referrer-policy"], "no-referrer");
        assert_eq!(response.headers()["x-frame-options"], "SAMEORIGIN");
    }

    #[test]
    fn allows_same_origin_ip_and_localhost_hosts() {
        assert!(is_allowed_origin(
            "http://127.0.0.1:8080",
            Some("127.0.0.1:8080"),
            None
        ));
        assert!(is_allowed_origin(
            "http://192.168.1.20:8080",
            Some("192.168.1.20:8080"),
            None
        ));
        assert!(is_allowed_origin(
            "http://localhost:8080",
            Some("localhost:8080"),
            None
        ));
    }

    #[test]
    fn rejects_dns_rebinding_and_unrelated_private_origins() {
        assert!(!is_allowed_origin(
            "http://attacker.example",
            Some("attacker.example"),
            None
        ));
        assert!(!is_allowed_origin(
            "http://192.168.1.90:3000",
            Some("192.168.1.20:8080"),
            None
        ));
    }

    #[test]
    fn custom_origins_are_exact_and_wildcard_is_rejected() {
        assert!(is_allowed_origin(
            "https://dupesift.example",
            Some("dupesift.example"),
            Some("https://dupesift.example")
        ));
        assert!(!is_allowed_origin(
            "https://other.example",
            Some("other.example"),
            Some("*")
        ));
    }
}

#[cfg(test)]
mod shutdown_drain_tests {
    use super::wait_and_drain;
    use dupesift_daemon::ShutdownToken;
    use std::time::Duration;

    // Release smoke test on Linux (v0.4.2): the HTTP task finished before the select observed the
    // shutdown signal, and the drain awaited the same JoinHandle again ("polled after completion").
    #[tokio::test]
    async fn drain_does_not_await_a_server_task_finished_in_the_select() {
        let shutdown = ShutdownToken::new();
        let server_task = tokio::spawn(async { std::io::Result::Ok(()) });
        while !server_task.is_finished() {
            tokio::task::yield_now().await;
        }
        let startup_task = tokio::spawn(async {});
        wait_and_drain(server_task, startup_task, &shutdown, Duration::from_secs(5)).await;
        assert!(shutdown.is_triggered());
    }
}

#[cfg(test)]
mod log_reload_tests {
    use super::build_log_subscriber;
    use dupesift_daemon::logctl::{LogControl, ParsedEnvFilter};
    use dupesift_ipc::protocol::LogLevel;
    use tracing_subscriber::prelude::*;

    #[test]
    fn logctl_reload_enables_debug_at_runtime() {
        let subscriber = build_log_subscriber(ParsedEnvFilter::parse(Some("info")));
        dupesift_core::tracing_init::with_test_subscriber(subscriber, || {
            assert!(tracing::enabled!(tracing::Level::INFO));
            assert!(
                !tracing::enabled!(tracing::Level::DEBUG),
                "DEBUG must be disabled under initial info filter"
            );

            dupesift_daemon::logctl::apply_saved_level(Some(LogLevel::Debug))
                .expect("runtime log-level reload handle must be installed");

            assert!(
                tracing::enabled!(tracing::Level::DEBUG),
                "DEBUG must be enabled after reloading log level to Debug"
            );

            dupesift_daemon::logctl::apply_saved_level(Some(LogLevel::Warn))
                .expect("lowering log level at runtime must succeed");

            assert!(
                !tracing::enabled!(tracing::Level::INFO),
                "INFO must be disabled after reloading log level to Warn"
            );
            assert!(
                !tracing::enabled!(tracing::Level::DEBUG),
                "DEBUG must be disabled after reloading log level to Warn"
            );
            assert!(
                tracing::enabled!(tracing::Level::WARN),
                "WARN must remain enabled after reloading log level to Warn"
            );
        });
    }

    #[test]
    fn server_subscriber_preserves_operator_targets_and_spans_across_reloads() {
        let parsed = ParsedEnvFilter::parse(Some(
            "info,dupesift_matcher=warn,dupesift_daemon=trace,dupesift_server[op{tag=alpha,id=1}]=debug",
        ));
        let (filter_layer, control) = LogControl::new(parsed);
        let subscriber = tracing_subscriber::registry()
            .with(filter_layer)
            .with(tracing_subscriber::fmt::layer());

        dupesift_core::tracing_init::with_test_subscriber(subscriber, || {
            control
                .apply_saved_level(Some(LogLevel::Debug))
                .expect("reload default to debug");
            assert!(tracing::enabled!(target: "dupesift_server", tracing::Level::DEBUG));
            assert!(!tracing::enabled!(target: "dupesift_matcher", tracing::Level::INFO));
            assert!(tracing::enabled!(target: "dupesift_matcher", tracing::Level::WARN));
            assert!(tracing::enabled!(target: "dupesift_daemon", tracing::Level::TRACE));

            control
                .apply_saved_level(Some(LogLevel::Error))
                .expect("reload default to error");
            assert!(!tracing::enabled!(target: "dupesift_server", tracing::Level::WARN));
            assert!(tracing::enabled!(target: "dupesift_matcher", tracing::Level::WARN));
            assert!(tracing::enabled!(target: "dupesift_daemon", tracing::Level::TRACE));

            let span = tracing::error_span!(target: "dupesift_server", "op", tag = "alpha", id = 1);
            let _entered = span.enter();
            assert!(tracing::enabled!(target: "dupesift_server", tracing::Level::DEBUG));
        });
    }

    #[test]
    fn startup_log_precedence_prefers_saved_ui_level_over_rust_log_over_info() {
        // 1. Saved UI level beats RUST_LOG default while keeping per-target directives.
        let (layer1, control1) =
            LogControl::new(ParsedEnvFilter::parse(Some("info,dupesift_matcher=warn")));
        let sub1 = tracing_subscriber::registry().with(layer1);
        dupesift_core::tracing_init::with_test_subscriber(sub1, || {
            control1
                .apply_saved_level(Some(LogLevel::Debug))
                .expect("apply saved debug");
            assert_eq!(control1.status().default_level, LogLevel::Debug.into());
            assert!(tracing::enabled!(target: "dupesift_server", tracing::Level::DEBUG));
            assert!(!tracing::enabled!(target: "dupesift_matcher", tracing::Level::INFO));
            assert!(tracing::enabled!(target: "dupesift_matcher", tracing::Level::WARN));
        });

        // 2. When no UI level is saved (None), valid RUST_LOG default beats Info.
        let (layer2, control2) =
            LogControl::new(ParsedEnvFilter::parse(Some("warn,dupesift_daemon=trace")));
        let sub2 = tracing_subscriber::registry().with(layer2);
        dupesift_core::tracing_init::with_test_subscriber(sub2, || {
            control2.apply_saved_level(None).expect("keep env default");
            assert_eq!(control2.status().default_level, LogLevel::Warn.into());
            assert!(!tracing::enabled!(target: "dupesift_server", tracing::Level::INFO));
            assert!(tracing::enabled!(target: "dupesift_server", tracing::Level::WARN));
            assert!(tracing::enabled!(target: "dupesift_daemon", tracing::Level::TRACE));
        });

        // 3. When neither UI level nor valid RUST_LOG default is present, fall back to Info.
        let parsed3 = ParsedEnvFilter::parse(Some("dupesift_matcher[broken"));
        assert!(parsed3.env_invalid());
        let (layer3, control3) = LogControl::new(parsed3);
        let sub3 = tracing_subscriber::registry().with(layer3);
        dupesift_core::tracing_init::with_test_subscriber(sub3, || {
            control3.apply_saved_level(None).expect("fallback info");
            assert_eq!(control3.status().default_level, LogLevel::Info.into());
            assert!(tracing::enabled!(target: "dupesift_server", tracing::Level::INFO));
            assert!(!tracing::enabled!(target: "dupesift_server", tracing::Level::DEBUG));
        });
    }
}
