use crate::{auth::AuthState, bootstrap, rpc};
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use dupesift_core::NormalizedPath;
use dupesift_daemon::ShutdownToken;
use dupesift_db::repo::{FilesRepo, NewFile};
use std::sync::Arc;
use tempfile::tempdir;
use tower::ServiceExt;

fn setup_test_app(token: Option<&str>) -> (axum::Router, AuthState, ShutdownToken) {
    let (app, auth, shutdown, _) = build_test_app(token);
    (app, auth, shutdown)
}

/// The same app with the bootstrap phase at `Running`, so `/api/rpc/{cmd}` reaches `handle_rpc`.
async fn setup_running_app(token: Option<&str>) -> (axum::Router, AuthState) {
    let (app, auth, _, bootstrap_state) = build_test_app(token);
    bootstrap_state.set_running().await;
    (app, auth)
}

fn build_test_app(
    token: Option<&str>,
) -> (
    axum::Router,
    AuthState,
    ShutdownToken,
    bootstrap::BootstrapState,
) {
    let shutdown = ShutdownToken::new();
    let auth = AuthState::new(token.map(str::to_string));
    let engine_status = Arc::new(tokio::sync::RwLock::new(
        crate::engine::EngineStatus::default(),
    ));
    let temp = tempdir().expect("tempdir");

    let bootstrap_state = bootstrap::BootstrapState::new(shutdown.clone())
        .with_engine_status(Arc::clone(&engine_status))
        .with_auth(auth.clone());

    let server_state = rpc::ServerState::new_pending(
        shutdown.clone(),
        Arc::clone(&engine_status),
        auth.clone(),
        temp.path().into(),
    );

    let bootstrap_routes = bootstrap::create_bootstrap_routes(bootstrap_state.clone());
    let rpc_routes = axum::Router::new()
        .route("/api/rpc/{cmd}", axum::routing::post(rpc::handle_rpc))
        .route(
            "/api/thumbnail/{file_id}",
            axum::routing::get(rpc::handle_thumbnail_binary),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            bootstrap_state.clone(),
            bootstrap::block_rpc_during_bootstrap,
        ))
        .with_state(server_state);

    // The router owns the media dir, so it lives as long as the app instead of being deleted here.
    let temp = Arc::new(temp);
    let app = bootstrap_routes
        .merge(rpc_routes)
        .route(
            "/asset.js",
            axum::routing::get(|| async { "console.log('synthetic asset')" }),
        )
        .layer(axum::middleware::from_fn_with_state(
            auth.clone(),
            crate::auth::guard_requests,
        ))
        .layer(axum::middleware::map_request(
            |mut req: Request<Body>| async move {
                if req
                    .extensions()
                    .get::<axum::extract::connect_info::ConnectInfo<std::net::SocketAddr>>()
                    .is_none()
                {
                    req.extensions_mut()
                        .insert(axum::extract::connect_info::ConnectInfo(
                            std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
                        ));
                }
                req
            },
        ))
        .layer(axum::Extension(temp));
    (app, auth, shutdown, bootstrap_state)
}

/// A JSON RPC call like the UI's. Send a JSON body (`{}`): with this content type an empty body is
/// rejected as 400 by the `Json` extractor before `handle_rpc` checks auth.
fn rpc_request(cmd: &str) -> axum::http::request::Builder {
    Request::builder()
        .method("POST")
        .uri(format!("/api/rpc/{cmd}"))
        .header(header::CONTENT_TYPE, "application/json")
}

#[tokio::test]
async fn test_rpc_requires_auth_and_csrf_when_running() {
    let (app, auth) = setup_running_app(Some("test-secret-token")).await;
    let session_id = auth.create_session().await;
    let cookie = format!("dupesift_session={session_id}");
    let cases = [
        (
            "no credentials",
            rpc_request("ping_daemon"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "wrong bearer",
            rpc_request("ping_daemon").header(header::AUTHORIZATION, "Bearer wrong"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "cookie without CSRF header",
            rpc_request("ping_daemon").header(header::COOKIE, cookie.as_str()),
            StatusCode::FORBIDDEN,
        ),
        (
            "cookie with CSRF header",
            rpc_request("ping_daemon")
                .header(header::COOKIE, cookie.as_str())
                .header("x-dupesift-request", "1"),
            StatusCode::OK,
        ),
        (
            "bearer",
            rpc_request("ping_daemon").header(header::AUTHORIZATION, "Bearer test-secret-token"),
            StatusCode::OK,
        ),
    ];
    for (name, req, expected) in cases {
        let res = app
            .clone()
            .oneshot(req.body(Body::from("{}")).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), expected, "{name}");
    }
}

/// `handle_rpc` is where RPC auth happens: `guard_requests` only rate-limits failed bearer tokens
/// and checks the Host when no token is set, so this router has no other auth layer.
#[tokio::test]
async fn test_handle_rpc_checks_auth_without_outer_guard() {
    let auth = AuthState::new(Some("test-secret-token".to_owned()));
    let temp = tempdir().expect("tempdir");
    let state = rpc::ServerState::new_pending(
        ShutdownToken::new(),
        Arc::new(tokio::sync::RwLock::new(
            crate::engine::EngineStatus::default(),
        )),
        auth.clone(),
        temp.path().into(),
    );
    let app = axum::Router::new()
        .route("/api/rpc/{cmd}", axum::routing::post(rpc::handle_rpc))
        .with_state(state);
    let session_id = auth.create_session().await;
    for (name, req, expected) in [
        (
            "no credentials",
            rpc_request("ping_daemon"),
            StatusCode::UNAUTHORIZED,
        ),
        (
            "cookie without CSRF header",
            rpc_request("ping_daemon")
                .header(header::COOKIE, format!("dupesift_session={session_id}")),
            StatusCode::FORBIDDEN,
        ),
        (
            "bearer",
            rpc_request("ping_daemon").header(header::AUTHORIZATION, "Bearer test-secret-token"),
            StatusCode::OK,
        ),
    ] {
        let res = app
            .clone()
            .oneshot(req.body(Body::from("{}")).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), expected, "{name}");
    }
}

#[tokio::test]
async fn test_login_valid_token() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));

    let req = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-dupesift-request", "1")
        .body(Body::from(r#"{"token":"test-secret-token"}"#))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header must be present")
        .to_str()
        .unwrap();

    assert!(cookie.contains("dupesift_session="));
    assert!(cookie.contains("HttpOnly"));
    assert!(cookie.contains("SameSite=Strict"));
    assert!(cookie.contains("Path=/"));
    assert!(!cookie.contains("Secure")); // plain http by default
}

#[tokio::test]
async fn test_login_valid_token_secure_over_https() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));

    let req = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-proto", "https")
        .body(Body::from(r#"{"token":"test-secret-token"}"#))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header must be present")
        .to_str()
        .unwrap();

    assert!(cookie.contains("dupesift_session="));
    assert!(cookie.contains("Secure"));
}

#[tokio::test]
async fn test_login_invalid_token() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));

    let req = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"token":"wrong-token"}"#))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert!(!res.headers().contains_key(header::SET_COOKIE));
}

#[tokio::test]
async fn test_cookie_accepted_on_protected_route() {
    let (app, auth, _) = setup_test_app(Some("test-secret-token"));

    let session_id = auth.create_session().await;
    let req = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .header(header::COOKIE, format!("dupesift_session={session_id}"))
        .body(Body::empty())
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_thumbnail_requires_cookie_and_rejects_query_token() {
    let temp = tempdir().expect("tempdir");
    let db = dupesift_db::open_in_memory().expect("open db");
    let file_id = FilesRepo::new(db.conn())
        .insert(&NewFile {
            path: NormalizedPath::new("/synthetic/thumbnail.mp4"),
            size_bytes: 123,
            ..Default::default()
        })
        .expect("insert file")
        .0;
    let thumbnail_bytes = vec![0xFF, 0xD8, 0x01, 0x02, 0xFF, 0xD9];
    let expected_bytes = thumbnail_bytes.clone();
    let thumbnails = Arc::new(
        dupesift_daemon::ThumbnailProvider::new(temp.path().join("thumbs"), None)
            .with_test_decode_hook(move || Ok(thumbnail_bytes.clone())),
    );
    let shutdown = ShutdownToken::new();
    let handler = Arc::new(
        dupesift_daemon::DaemonRequestHandler::new(
            Arc::new(std::sync::Mutex::new(db)),
            shutdown.clone(),
            "scan".to_owned(),
            Arc::new(dupesift_daemon::OsFileRemover),
        )
        .with_thumbnails(thumbnails),
    );
    let auth = AuthState::new(Some("test-secret-token".to_owned()));
    let engine_status = Arc::new(tokio::sync::RwLock::new(
        crate::engine::EngineStatus::default(),
    ));
    let bootstrap_state = bootstrap::BootstrapState::new(shutdown.clone())
        .with_engine_status(Arc::clone(&engine_status))
        .with_auth(auth.clone());
    bootstrap_state.set_running().await;
    let server_state = rpc::ServerState::new(
        handler,
        shutdown,
        Arc::clone(&engine_status),
        auth.clone(),
        temp.path().into(),
    );
    let app = bootstrap::create_bootstrap_routes(bootstrap_state.clone()).merge(
        axum::Router::new()
            .route(
                "/api/thumbnail/{file_id}",
                axum::routing::get(rpc::handle_thumbnail_binary),
            )
            .route_layer(axum::middleware::from_fn_with_state(
                bootstrap_state,
                bootstrap::block_rpc_during_bootstrap,
            ))
            .with_state(server_state),
    );

    let token_request = Request::builder()
        .method("GET")
        .uri(format!(
            "/api/thumbnail/{file_id}?token=test-secret-token&rev=v1"
        ))
        .body(Body::empty())
        .unwrap();
    let token_response = app.clone().oneshot(token_request).await.unwrap();
    assert_eq!(token_response.status(), StatusCode::UNAUTHORIZED);

    let session_id = auth.create_session().await;
    let session_request = Request::builder()
        .method("GET")
        .uri(format!("/api/thumbnail/{file_id}?rev=v1"))
        .header(header::COOKIE, format!("dupesift_session={session_id}"))
        .body(Body::empty())
        .unwrap();
    let session_response = app.oneshot(session_request).await.unwrap();
    assert_eq!(session_response.status(), StatusCode::OK);
    assert_eq!(
        to_bytes(session_response.into_body(), usize::MAX)
            .await
            .expect("thumbnail body")
            .as_ref(),
        expected_bytes
    );
}

#[tokio::test]
async fn test_cookie_without_csrf_rejected_on_state_changing_route() {
    let (app, auth, _) = setup_test_app(Some("test-secret-token"));

    let session_id = auth.create_session().await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/bootstrap/decide")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, format!("dupesift_session={session_id}"))
        // Missing X-dupesift-Request header
        .body(Body::from(r#"{"plan_id":"p1","choice":"migrate"}"#))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn test_cookie_with_csrf_accepted_on_state_changing_route() {
    let (app, auth, _) = setup_test_app(Some("test-secret-token"));

    let session_id = auth.create_session().await;
    let req = Request::builder()
        .method("POST")
        .uri("/api/bootstrap/decide")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, format!("dupesift_session={session_id}"))
        .header("x-dupesift-request", "1")
        .body(Body::from(r#"{"plan_id":"p1","choice":"migrate"}"#))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    // Auth passed: failure is due to missing active plan (BAD_REQUEST 400), NOT 401 or 403!
    assert_ne!(res.status(), StatusCode::UNAUTHORIZED);
    assert_ne!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_bearer_still_works_without_csrf() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));

    let req = Request::builder()
        .method("POST")
        .uri("/api/bootstrap/decide")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, "Bearer test-secret-token")
        // No CSRF header, no cookie
        .body(Body::from(r#"{"plan_id":"p1","choice":"migrate"}"#))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    // Bearer bypasses CSRF: auth succeeds, reaches handler (which gives 400 Bad Request for invalid plan)
    assert_ne!(res.status(), StatusCode::UNAUTHORIZED);
    assert_ne!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_no_token_configured_unchanged() {
    let (app, _, shutdown) = setup_test_app(None);

    // 1. GET state works without any auth
    let req = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .header(header::HOST, "127.0.0.1:8080")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 2. POST shutdown works without any auth
    let req = Request::builder()
        .method("POST")
        .uri("/api/bootstrap/shutdown")
        .header(header::HOST, "127.0.0.1:8080")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(shutdown.is_triggered());

    // 3. POST login returns Bad Request when auth is not configured
    let req = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::HOST, "127.0.0.1:8080")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"token":"any"}"#))
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_rate_limiting_failed_logins() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));

    // Send 5 failed login attempts
    for i in 0..5 {
        let req = Request::builder()
            .method("POST")
            .uri("/api/login")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", "203.0.113.42")
            .body(Body::from(r#"{"token":"bad"}"#))
            .unwrap();

        let res = app.clone().oneshot(req).await.unwrap();
        if i < 4 {
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        } else {
            // 5th attempt or subsequent must be blocked
            let status = res.status();
            assert!(status == StatusCode::UNAUTHORIZED || status == StatusCode::TOO_MANY_REQUESTS);
        }
    }

    // Attempt 6 from the same IP must be rate limited (429)
    let req = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "203.0.113.42")
        .body(Body::from(r#"{"token":"bad"}"#))
        .unwrap();

    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);

    // Attempt from a different IP is NOT blocked
    let req = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "203.0.113.99")
        .body(Body::from(r#"{"token":"bad"}"#))
        .unwrap();

    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_logout_revokes_session() {
    let (app, auth, _) = setup_test_app(Some("test-secret-token"));

    let session_id = auth.create_session().await;

    // Verify session initially works
    let req = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .header(header::COOKIE, format!("dupesift_session={session_id}"))
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // Call /api/logout
    let req = Request::builder()
        .method("POST")
        .uri("/api/logout")
        .header(header::COOKIE, format!("dupesift_session={session_id}"))
        .header("x-dupesift-request", "1")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie on logout")
        .to_str()
        .unwrap();
    assert!(cookie.contains("Max-Age=0"));

    // Subsequent request with that session cookie is now UNAUTHORIZED
    let req = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .header(header::COOKIE, format!("dupesift_session={session_id}"))
        .body(Body::empty())
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_rate_limiting_spoofed_xff_from_non_loopback_cannot_escape_block() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));
    let attacker_peer: std::net::SocketAddr = "198.51.100.77:4321".parse().unwrap();

    // Attacker sends 5 failed attempts from non-loopback peer 198.51.100.77,
    // each time rotating a spoofed X-Forwarded-For header to try bypassing rate limit.
    for i in 0..5 {
        let spoofed_ip = format!("10.99.0.{i}");
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/login")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", spoofed_ip)
            .body(Body::from(r#"{"token":"wrong-password"}"#))
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::connect_info::ConnectInfo(attacker_peer));

        let res = app.clone().oneshot(req).await.unwrap();
        if i < 4 {
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        } else {
            let status = res.status();
            assert!(status == StatusCode::UNAUTHORIZED || status == StatusCode::TOO_MANY_REQUESTS);
        }
    }

    // 6th attempt: attacker rotates to yet another fake IP ("1.2.3.4")
    let mut req = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "1.2.3.4")
        .body(Body::from(r#"{"token":"wrong-password"}"#))
        .unwrap();
    req.extensions_mut()
        .insert(axum::extract::connect_info::ConnectInfo(attacker_peer));

    let res = app.clone().oneshot(req).await.unwrap();
    // Must be blocked because limiter is keyed by peer TCP address 198.51.100.77!
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);

    // Another innocent client from a different external peer address is NOT blocked
    let innocent_peer: std::net::SocketAddr = "198.51.100.88:4321".parse().unwrap();
    let mut innocent_request = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"token":"wrong-password"}"#))
        .unwrap();
    innocent_request
        .extensions_mut()
        .insert(axum::extract::connect_info::ConnectInfo(innocent_peer));

    let innocent_response = app.oneshot(innocent_request).await.unwrap();
    assert_eq!(innocent_response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn test_rate_limiting_loopback_peer_with_xff_uses_forwarded_address() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));
    let loopback_proxy: std::net::SocketAddr = "127.0.0.1:8080".parse().unwrap();

    // Client 1 behind local proxy fails 5 times
    for i in 0..5 {
        let mut req = Request::builder()
            .method("POST")
            .uri("/api/login")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", "203.0.113.101")
            .body(Body::from(r#"{"token":"wrong"}"#))
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::connect_info::ConnectInfo(loopback_proxy));

        let res = app.clone().oneshot(req).await.unwrap();
        if i < 4 {
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        }
    }

    // Client 1's next attempt is blocked
    let mut first_request = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "203.0.113.101")
        .body(Body::from(r#"{"token":"wrong"}"#))
        .unwrap();
    first_request
        .extensions_mut()
        .insert(axum::extract::connect_info::ConnectInfo(loopback_proxy));
    let first_response = app.clone().oneshot(first_request).await.unwrap();
    assert_eq!(first_response.status(), StatusCode::TOO_MANY_REQUESTS);

    // Client 2 arriving via the SAME reverse proxy (127.0.0.1:8080) with a different XFF is NOT blocked
    let mut second_request = Request::builder()
        .method("POST")
        .uri("/api/login")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "203.0.113.202")
        .body(Body::from(r#"{"token":"wrong"}"#))
        .unwrap();
    second_request
        .extensions_mut()
        .insert(axum::extract::connect_info::ConnectInfo(loopback_proxy));
    let second_response = app.oneshot(second_request).await.unwrap();
    assert_eq!(second_response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn wrong_bearer_tokens_outside_login_are_rate_limited_per_ip() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));
    let bearer_request = |token: &str| {
        Request::builder()
            .method("GET")
            .uri("/api/bootstrap/state")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap()
    };

    for _ in 0..5 {
        let res = app.clone().oneshot(bearer_request("guess")).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    // Blocked now, even with the right token, until the block expires.
    for token in ["guess", "test-secret-token"] {
        let res = app.clone().oneshot(bearer_request(token)).await.unwrap();
        assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(res.headers().contains_key(header::RETRY_AFTER));
    }

    // A thumbnail guess from the same IP is blocked as well.
    let thumb = Request::builder()
        .method("GET")
        .uri("/api/thumbnail/1")
        .header(header::AUTHORIZATION, "Bearer guess")
        .body(Body::empty())
        .unwrap();
    let res = app.oneshot(thumb).await.unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn blocked_ip_cannot_bypass_rate_limit_without_bearer_header() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));
    let bearer_request = |token: &str| {
        Request::builder()
            .method("GET")
            .uri("/api/bootstrap/state")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap()
    };

    for _ in 0..5 {
        let res = app.clone().oneshot(bearer_request("guess")).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    let unauthenticated = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .body(Body::empty())
        .unwrap();
    let res = app.oneshot(unauthenticated).await.unwrap();
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(res.headers().contains_key(header::RETRY_AFTER));
}

#[tokio::test]
async fn blocked_ip_session_cookie_is_still_rate_limited() {
    let (app, auth, _) = setup_test_app(Some("test-secret-token"));
    let session_id = auth.create_session().await;
    for _ in 0..5 {
        let req = Request::builder()
            .method("GET")
            .uri("/api/bootstrap/state")
            .header(header::AUTHORIZATION, "Bearer guess")
            .header("x-forwarded-for", "203.0.113.44")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    let req = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .header(header::COOKIE, format!("dupesift_session={session_id}"))
        .header("x-forwarded-for", "203.0.113.44")
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(req).await.unwrap();
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn blocked_ip_does_not_lock_out_health_or_static_assets() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));
    for _ in 0..5 {
        let req = Request::builder()
            .method("GET")
            .uri("/api/bootstrap/state")
            .header(header::AUTHORIZATION, "Bearer guess")
            .header("x-forwarded-for", "203.0.113.45")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    for path in ["/health", "/asset.js"] {
        let req = Request::builder()
            .method("GET")
            .uri(path)
            .header("x-forwarded-for", "203.0.113.45")
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
}

#[tokio::test]
async fn requests_without_a_bearer_header_do_not_count_as_failures() {
    let (app, _, _) = setup_test_app(Some("test-secret-token"));
    for _ in 0..8 {
        let req = Request::builder()
            .method("GET")
            .uri("/api/bootstrap/state")
            .body(Body::empty())
            .unwrap();
        let res = app.clone().oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let req = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .header(header::AUTHORIZATION, "Bearer test-secret-token")
        .body(Body::empty())
        .unwrap();
    let res = app.oneshot(req).await.unwrap();
    assert_ne!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_ne!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn tokenless_server_rejects_a_rebound_dns_host() {
    let (app, _, _) = setup_test_app(None);
    let state_request = |host: &str| {
        Request::builder()
            .method("GET")
            .uri("/api/bootstrap/state")
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap()
    };

    let res = app
        .clone()
        .oneshot(state_request("attacker.example:43210"))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    for host in [
        "127.0.0.1:43210",
        "localhost:43210",
        "[::1]:43210",
        "LOCALHOST",
    ] {
        let res = app.clone().oneshot(state_request(host)).await.unwrap();
        assert_ne!(res.status(), StatusCode::FORBIDDEN, "{host}");
    }

    // A missing or non-UTF-8 Host cannot be shown to be loopback: fail closed.
    let missing = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(missing).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let non_utf8 = Request::builder()
        .method("GET")
        .uri("/api/bootstrap/state")
        .header(
            header::HOST,
            axum::http::HeaderValue::from_bytes(b"local\xffhost").unwrap(),
        )
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(non_utf8).await.unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // HTTP/2 requests carry the host in the URI authority.
    let authority = Request::builder()
        .method("GET")
        .uri("http://127.0.0.1:43210/api/bootstrap/state")
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(authority).await.unwrap();
    assert_ne!(res.status(), StatusCode::FORBIDDEN);
}

#[test]
fn tokenless_host_allows_loopback_names_and_configured_proxy_hosts() {
    use crate::auth::is_trusted_tokenless_host as trusted;
    assert!(trusted("localhost:8080", None));
    assert!(trusted("127.0.0.1", None));
    assert!(trusted("[::1]:8080", None));
    assert!(!trusted("rebind.example:8080", None));
    assert!(!trusted("", None));
    let proxy = Some("https://nas.example:8443, http://other.example");
    assert!(trusted("nas.example", proxy));
    assert!(trusted("NAS.example:443", proxy));
    assert!(!trusted("evil.example", proxy));
}
