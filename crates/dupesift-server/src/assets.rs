use axum::{
    body::Body,
    extract::Request,
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../app/dist"]
pub struct WebAssets;

#[must_use]
pub fn mime_for_path(path: &str) -> &'static str {
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str);
    if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("html")) {
        "text/html; charset=utf-8"
    } else if extension
        .is_some_and(|ext| ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("mjs"))
    {
        "application/javascript; charset=utf-8"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("css")) {
        "text/css; charset=utf-8"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("json")) {
        "application/json"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("svg")) {
        "image/svg+xml"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("png")) {
        "image/png"
    } else if extension
        .is_some_and(|ext| ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg"))
    {
        "image/jpeg"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("webp")) {
        "image/webp"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("ico")) {
        "image/x-icon"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("woff2")) {
        "font/woff2"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("woff")) {
        "font/woff"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("ttf")) {
        "font/ttf"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("txt")) {
        "text/plain; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

fn extension_is(path: &str, expected: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

fn inject_web_flag(html: &str) -> String {
    if html.contains("<head>") {
        html.replacen(
            "<head>",
            "<head><script>window.__DUPESIFT_WEB__ = true;</script>",
            1,
        )
    } else {
        format!("<script>window.__DUPESIFT_WEB__ = true;</script>{html}")
    }
}

fn html_no_cache_response(mime: &'static str, body: impl Into<Body>) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, HeaderValue::from_static(mime))
        .header(
            header::CACHE_CONTROL,
            HeaderValue::from_static("no-cache, no-store, must-revalidate"),
        )
        .body(body.into())
        .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "error").into_response())
}

fn get_injected_index_html() -> Option<&'static str> {
    static INJECTED_INDEX: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    INJECTED_INDEX
        .get_or_init(|| {
            WebAssets::get("index.html").map(|file| {
                let html = String::from_utf8_lossy(&file.data);
                inject_web_flag(&html)
            })
        })
        .as_deref()
}

fn encoding_quality(accepted: &str, encoding: &str) -> f32 {
    let mut wildcard = 0.0;
    for entry in accepted.split(',') {
        let mut parts = entry.split(';');
        let name = parts.next().unwrap_or("").trim();
        let quality = parts
            .filter_map(|part| part.trim().split_once('='))
            .find(|(key, _)| key.trim().eq_ignore_ascii_case("q"))
            .map_or(1.0, |(_, value)| {
                value
                    .trim()
                    .parse::<f32>()
                    .ok()
                    .filter(|q| (0.0..=1.0).contains(q))
                    .unwrap_or(0.0)
            });
        if name.eq_ignore_ascii_case(encoding) {
            return quality;
        }
        if name == "*" {
            wildcard = quality;
        }
    }
    wildcard
}

/// Hashed build output only; other paths that merely contain the word must revalidate.
fn is_immutable_asset(clean_path: &str) -> bool {
    clean_path.starts_with("_app/immutable/")
}

async fn serve_from_disk(dist_dir: &str, clean_path: &str) -> Option<Response> {
    let canonical_dist = tokio::fs::canonicalize(dist_dir).await.ok()?;
    let candidate = canonical_dist.join(clean_path);
    if let Ok(canonical_target) = tokio::fs::canonicalize(&candidate).await {
        // 심볼릭 링크 및 경로 탈출 검증: 실제 물리 경로가 dist_dir 내부인지 확인
        if !canonical_target.starts_with(&canonical_dist) {
            return Some((StatusCode::FORBIDDEN, "Forbidden").into_response());
        }
        if let Ok(metadata) = tokio::fs::metadata(&canonical_target).await
            && metadata.is_file()
            && let Ok(bytes) = tokio::fs::read(&canonical_target).await
        {
            let mime = mime_for_path(clean_path);
            if extension_is(clean_path, "html") {
                let html = String::from_utf8_lossy(&bytes);
                return Some(html_no_cache_response(mime, inject_web_flag(&html)));
            }
            let cache_control = if is_immutable_asset(clean_path) {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache, must-revalidate"
            };
            return Some(
                Response::builder()
                    .header(header::CONTENT_TYPE, HeaderValue::from_static(mime))
                    .header(
                        header::CACHE_CONTROL,
                        HeaderValue::from_static(cache_control),
                    )
                    .body(Body::from(bytes))
                    .unwrap_or_else(|_| {
                        (StatusCode::INTERNAL_SERVER_ERROR, "error").into_response()
                    }),
            );
        }
    }

    if !clean_path.starts_with("api/") && !clean_path.contains('.') {
        let fallback = canonical_dist.join("index.html");
        if let Ok(canonical_fallback) = tokio::fs::canonicalize(&fallback).await
            && canonical_fallback.starts_with(&canonical_dist)
            && let Ok(bytes) = tokio::fs::read(&canonical_fallback).await
        {
            let html = String::from_utf8_lossy(&bytes);
            return Some(html_no_cache_response(
                "text/html; charset=utf-8",
                inject_web_flag(&html),
            ));
        }
    }

    None
}

pub async fn serve_static(req: Request) -> Response {
    let raw_path = req.uri().path().trim_start_matches('/');

    // 디렉터리 이탈(Path Traversal) 및 보안상 위험한 특수 문자 검증
    if raw_path.contains("..") || raw_path.contains('\\') || raw_path.contains('\0') {
        return (StatusCode::FORBIDDEN, "Forbidden").into_response();
    }

    let clean_path = if raw_path.is_empty() {
        "index.html"
    } else {
        raw_path
    };

    // If an external directory is specified via DUPESIFT_WEB_DIST, try serving from disk first:
    if let Ok(dist_dir) = std::env::var("DUPESIFT_WEB_DIST")
        && let Some(resp) = serve_from_disk(&dist_dir, clean_path).await
    {
        return resp;
    }

    // Serve cached index.html for root or index.html requests
    if clean_path == "index.html"
        && let Some(injected) = get_injected_index_html()
    {
        return html_no_cache_response("text/html; charset=utf-8", injected);
    }

    let accept_encoding = req
        .headers()
        .get(header::ACCEPT_ENCODING)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");

    // Try embedded assets:
    if let Some(file) = WebAssets::get(clean_path) {
        let mime = mime_for_path(clean_path);
        if extension_is(clean_path, "html") {
            let html = String::from_utf8_lossy(&file.data);
            return html_no_cache_response(mime, inject_web_flag(&html));
        }

        // BLD-04: 사전 압축 자산(.br / .gz) 협상 우선 확인 (Accept-Encoding 기반)
        let br_quality = encoding_quality(accept_encoding, "br");
        let gzip_quality = encoding_quality(accept_encoding, "gzip");
        let mut encodings = [("br", br_quality), ("gzip", gzip_quality)];
        if gzip_quality > br_quality {
            encodings.swap(0, 1);
        }
        let compressed = encodings.into_iter().find_map(|(encoding, quality)| {
            let suffix = if encoding == "gzip" { "gz" } else { "br" };
            (quality > 0.0)
                .then(|| WebAssets::get(&format!("{clean_path}.{suffix}")))
                .flatten()
                .map(|asset| (asset.data, Some(encoding)))
        });
        let (content_data, encoding_header) = compressed.unwrap_or((file.data, None));

        let mut builder = Response::builder()
            .header(header::CONTENT_TYPE, HeaderValue::from_static(mime))
            .header(header::VARY, HeaderValue::from_static("Accept-Encoding"));

        if let Some(enc) = encoding_header {
            builder = builder.header(header::CONTENT_ENCODING, HeaderValue::from_static(enc));
        }

        // BLD-05: 해시가 포함된 불변 자산(_app/immutable/...)만 immutable 캐시 부여
        // 루트의 비해시 정적 자산(favicon, manifest 등)은 업데이트 반영을 위해 must-revalidate 부여
        if is_immutable_asset(clean_path) {
            builder = builder.header(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=31536000, immutable"),
            );
        } else {
            builder = builder.header(
                header::CACHE_CONTROL,
                HeaderValue::from_static("no-cache, must-revalidate"),
            );
        }

        return builder
            .body(Body::from(content_data))
            .unwrap_or_else(|_| (StatusCode::INTERNAL_SERVER_ERROR, "error").into_response());
    }

    // SPA fallback: for non-API routes without extensions, serve index.html
    if !clean_path.starts_with("api/")
        && !clean_path.contains('.')
        && let Some(injected) = get_injected_index_html()
    {
        return html_no_cache_response("text/html; charset=utf-8", injected);
    }

    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoding_quality_respects_tokens_and_explicit_exclusions() {
        for (actual, expected) in [
            (encoding_quality("br;q=0, *;q=1", "br"), 0.0),
            (encoding_quality("xbr, gzip", "br"), 0.0),
            (encoding_quality("BR; q=0.5", "br"), 0.5),
            (encoding_quality("*;q=0.3", "gzip"), 0.3),
            (encoding_quality("br;q=invalid", "br"), 0.0),
        ] {
            assert!((actual - expected).abs() < 0.000_001);
        }
    }

    #[tokio::test]
    async fn compressed_assets_respect_explicit_encoding_rejection() {
        let asset = WebAssets::iter()
            .find_map(|name| {
                name.strip_suffix(".br")
                    .filter(|name| !extension_is(name, "html"))
                    .map(str::to_owned)
            })
            .expect("UI build must include compressed assets");
        let req = Request::builder()
            .uri(format!("/{asset}"))
            .header(header::ACCEPT_ENCODING, "br;q=0, gzip;q=0")
            .body(Body::empty())
            .unwrap();
        let response = serve_static(req).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
    }

    #[tokio::test]
    async fn test_path_traversal_forbidden() {
        let req = Request::builder()
            .uri("/../secret.txt")
            .body(Body::empty())
            .unwrap();
        let resp = serve_static(req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let req = Request::builder()
            .uri("/foo/..\\bar")
            .body(Body::empty())
            .unwrap();
        let resp = serve_static(req).await;
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn test_cache_control_headers_bld05() {
        // SPA fallback / non-existent root asset should get no-cache
        let req = Request::builder()
            .uri("/some-route")
            .body(Body::empty())
            .unwrap();
        let resp = serve_static(req).await;
        // The embedded UI build is required (see the compressed-asset test), so the route falls back
        // to index.html and must not be cached.
        assert_eq!(resp.status(), StatusCode::OK);
        let cc = resp
            .headers()
            .get(header::CACHE_CONTROL)
            .expect("SPA fallback must set Cache-Control");
        assert!(cc.to_str().unwrap().contains("no-cache"), "{cc:?}");
    }

    #[tokio::test]
    async fn external_dist_injects_web_flag_and_supports_spa_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        tokio::fs::write(
            dir.path().join("index.html"),
            "<!doctype html><html><head></head><body>ok</body></html>",
        )
        .await
        .expect("write index");
        tokio::fs::create_dir_all(dir.path().join("_app/immutable"))
            .await
            .expect("mkdir immutable");
        tokio::fs::write(dir.path().join("_app/immutable/app.js"), "console.log(1);")
            .await
            .expect("write js");

        let dist = dir.path().to_str().expect("utf8 path");

        let html_resp = serve_from_disk(dist, "index.html")
            .await
            .expect("index response");
        assert_eq!(html_resp.status(), StatusCode::OK);
        assert!(
            html_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("no-cache")
        );
        let html_bytes = axum::body::to_bytes(html_resp.into_body(), 1024 * 64)
            .await
            .expect("body");
        let html_text = String::from_utf8(html_bytes.to_vec()).expect("utf8");
        assert!(html_text.contains("window.__DUPESIFT_WEB__ = true;"));

        let spa_resp = serve_from_disk(dist, "dashboard")
            .await
            .expect("spa fallback response");
        let spa_bytes = axum::body::to_bytes(spa_resp.into_body(), 1024 * 64)
            .await
            .expect("spa body");
        assert!(
            String::from_utf8(spa_bytes.to_vec())
                .expect("utf8")
                .contains("window.__DUPESIFT_WEB__ = true;")
        );

        let js_resp = serve_from_disk(dist, "_app/immutable/app.js")
            .await
            .expect("js response");
        assert!(
            js_resp
                .headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap()
                .contains("immutable")
        );
    }

    #[test]
    fn only_hashed_app_assets_get_immutable_cache() {
        assert!(is_immutable_asset("_app/immutable/chunks/a.js"));
        assert!(!is_immutable_asset("immutable-notes.txt"));
        assert!(!is_immutable_asset("assets/immutable/logo.png"));
    }
}
