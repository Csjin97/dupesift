use super::*;

#[test]
fn csv_neutralizes_spreadsheet_formulas_like_ui_export() {
    for value in ["=SUM(1)", "+cmd", "-cmd", "@cmd", "\tcmd"] {
        assert_eq!(csv_field(value), format!("'{value}"));
    }
    assert_eq!(csv_field("\rcmd"), "\"'\rcmd\"");
    assert_eq!(csv_field("=a,\"b\""), "\"'=a,\"\"b\"\"\"");
    assert_eq!(csv_field("clip.mp4"), "clip.mp4");
}

#[test]
fn invalid_arguments_are_rejected_before_network_access() {
    assert!(parse_args(&[]).is_err());
    assert!(parse_args(&["remove".into()]).is_err());
    assert!(parse_args(&["groups".into(), "--format".into(), "xml".into()]).is_err());
    assert!(
        parse_args(&[
            "--url".into(),
            "http://127.0.0.1:nope".into(),
            "status".into()
        ])
        .is_err()
    );
    assert_eq!(
        parse_args(&[
            "groups".into(),
            "--strict".into(),
            "--format".into(),
            "csv".into(),
        ])
        .unwrap()
        .1,
        Command::Groups {
            format: OutputFormat::Csv,
            strict: true,
        }
    );
    assert!(
        parse_args(&[
            "--url".into(),
            "http://localhost:8080/base?query=1".into(),
            "status".into()
        ])
        .is_err()
    );
    assert!(
        parse_args(&[
            "--url".into(),
            "http://localhost:8080/\r\nInjected: yes".into(),
            "status".into(),
        ])
        .is_err()
    );
}

#[test]
fn api_bearer_tokens_reject_header_delimiters_and_whitespace() {
    assert_eq!(
        validate_api_token("synthetic-token").unwrap(),
        "synthetic-token"
    );
    for invalid in ["token\r\nInjected: yes", "token with space", "token\0"] {
        assert!(validate_api_token(invalid).is_err(), "{invalid:?}");
    }
}

#[test]
fn chunked_json_response_is_decoded() {
    let response =
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n8\r\n{\"ok\":1}\r\n0\r\n\r\n";
    assert_eq!(
        parse_http_response(response).unwrap(),
        serde_json::json!({"ok":1})
    );
}

/// A chunk size near `usize::MAX` used to overflow `size + 2` (debug panic, release out-of-range
/// slice panic) instead of returning an error.
#[test]
fn oversized_chunk_size_is_an_error_not_a_panic() {
    for size in ["ffffffffffffffff", "fffffffffffffffe"] {
        let response = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{size}\r\nx");
        assert!(parse_http_response(response.as_bytes()).is_err(), "{size}");
    }
}

#[tokio::test]
async fn response_reader_enforces_its_limit() {
    let mut response = &b"12345"[..];
    let error = read_limited_response(&mut response, 4).await.unwrap_err();
    assert!(error.contains("exceeds 4 bytes"));
}

#[test]
fn csv_quotes_paths_and_doubles_embedded_quotes() {
    let groups: Vec<ClusterSummary> = serde_json::from_value(serde_json::json!([{
        "cluster_id": 7,
        "representative_trust": "Exact",
        "best_file_id": 9,
        "intro_outro": false,
        "review_status": "Unreviewed",
        "learned_grades": [],
        "group_best": [{
            "group_id": 7,
            "by_mode": {
                "archival": 9,
                "space_saving": 9,
                "max_quality": 9,
                "min_size": 9,
                "compatible": 9,
                "max_resolution": 9
            },
            "reason_by_mode": {
                "archival": "single_copy",
                "space_saving": "single_copy",
                "max_quality": "single_copy",
                "min_size": "single_copy",
                "compatible": "single_copy",
                "max_resolution": "single_copy"
            }
        }],
        "members": [{
            "file": {
                "file_id": 9,
                "path": "C:/clips/a,\"b\".mp4",
                "size_bytes": 5,
                "width": null,
                "height": null,
                "duration_ms": 1000,
                "bitrate_bps": null,
                "codec": null,
                "container": null,
                "is_best": true,
                "thumbnail": null,
                "thumbnail_revision": "revision"
            },
            "trust": "Exact",
            "group_id": 7
        }]
    }]))
    .unwrap();
    assert!(groups_to_csv(&groups).contains("\"C:/clips/a,\"\"b\"\".mp4\""));
}

#[tokio::test]
async fn server_authentication_failure_reports_401() {
    use axum::Router;
    use axum::routing::post;

    let app = Router::new().route(
        "/api/rpc/daemon_progress",
        post(|| async { (axum::http::StatusCode::UNAUTHORIZED, "unauthorized") }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let result = http_post(
        &format!("http://{address}"),
        "daemon_progress",
        &Value::Null,
    )
    .await;
    server.abort();
    assert_eq!(
        result.unwrap_err(),
        "HTTP 401 Unauthorized; set DUPESIFT_API_TOKEN"
    );
}

#[tokio::test]
async fn unavailable_server_is_reported_as_connection_failure() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let error = http_post(
        &format!("http://{address}"),
        "daemon_progress",
        &Value::Null,
    )
    .await
    .unwrap_err();
    assert!(error.contains("cannot connect"));
}

#[tokio::test]
async fn progress_command_reads_existing_server_rpc() {
    use axum::{Json, Router, routing::post};

    let app = Router::new().route(
        "/api/rpc/daemon_progress",
        post(|| async {
            Json(serde_json::json!({ "pending": 4, "running": 1, "done": 2, "failed": 0 }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let progress: ProgressSnapshot = serde_json::from_value(
        http_post(
            &format!("http://{address}"),
            "daemon_progress",
            &Value::Null,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    server.abort();
    assert_eq!(progress.pending, 4);
    assert_eq!(progress.running, 1);
}

#[tokio::test]
async fn groups_command_returns_last_complete_page_set_after_revision_retries() {
    use std::sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    };

    let revision = Arc::new(AtomicU64::new(0));
    let progress_revision = Arc::clone(&revision);
    let page_revision = Arc::clone(&revision);
    let app = axum::Router::new()
        .route(
            "/api/rpc/daemon_progress",
            axum::routing::post(move || {
                let revision = Arc::clone(&progress_revision);
                async move {
                    axum::Json(serde_json::json!({
                        "groups_revision": revision.fetch_add(1, Ordering::SeqCst)
                    }))
                }
            }),
        )
        .route(
            "/api/rpc/list_clusters",
            axum::routing::post(move || {
                let revision = Arc::clone(&page_revision);
                async move {
                    revision.fetch_add(1, Ordering::SeqCst);
                    axum::Json(Vec::<serde_json::Value>::new())
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let output = run(
        &format!("http://{address}"),
        Command::Groups {
            format: OutputFormat::Json,
            strict: false,
        },
    )
    .await
    .expect("non-strict groups should return the last completed attempt");
    assert_eq!(output, "[]");

    let error = run(
        &format!("http://{address}"),
        Command::Groups {
            format: OutputFormat::Json,
            strict: true,
        },
    )
    .await
    .unwrap_err();
    server.abort();
    assert!(error.contains("revision changed"));
}
