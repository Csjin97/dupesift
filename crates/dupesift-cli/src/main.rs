use std::fmt::Write as _;

use dupesift_ipc::protocol::{ClusterSummary, ProgressSnapshot};
use serde_json::Value;

const PAGE_SIZE: u32 = 100;
const HTTP_TIMEOUT_SECS: u64 = 15;
const MAX_HTTP_RESPONSE_BYTES: usize = 64 * 1024 * 1024;
const MAX_GROUP_PAGINATION_RETRIES: usize = 3;

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Status,
    Groups { format: OutputFormat, strict: bool },
    Rescan { path: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Json,
    Csv,
}

fn parse_args(args: &[String]) -> Result<(String, Command), String> {
    let mut url = format!("http://127.0.0.1:{}", dupesift_ipc::DEFAULT_HTTP_PORT);
    let mut rest = args;
    if rest.first().is_some_and(|arg| arg == "--url") {
        if rest.len() < 2 {
            return Err("--url requires a URL".into());
        }
        url.clone_from(&rest[1]);
        rest = &rest[2..];
    }
    if url::validate_base_url(&url).is_err() {
        return Err("--url must be an http:// URL with a host".into());
    }
    let (command, options) = rest.split_first().ok_or_else(usage)?;
    let command = match command.as_str() {
        "status" if options.is_empty() => Command::Status,
        "groups" => {
            let mut format = OutputFormat::Json;
            let mut strict = false;
            let mut index = 0;
            while index < options.len() {
                match options[index].as_str() {
                    "--format" if index + 1 < options.len() => {
                        format = match options[index + 1].as_str() {
                            "json" => OutputFormat::Json,
                            "csv" => OutputFormat::Csv,
                            value => return Err(format!("unknown groups format: {value}")),
                        };
                        index += 2;
                    }
                    "--strict" if !strict => {
                        strict = true;
                        index += 1;
                    }
                    _ => return Err(usage()),
                }
            }
            Command::Groups { format, strict }
        }
        "rescan" => match options {
            [path] if !path.trim().is_empty() => Command::Rescan { path: path.clone() },
            _ => return Err("rescan requires one directory path".into()),
        },
        _ => return Err(usage()),
    };
    Ok((url, command))
}

fn usage() -> String {
    format!(
        "usage: dupesift [--url http://host:{}] status | groups [--format json|csv] [--strict] | rescan <path>",
        dupesift_ipc::DEFAULT_HTTP_PORT
    )
}

mod url {
    pub(super) fn validate_base_url(url: &str) -> Result<(), ()> {
        if url.chars().any(|character| {
            !character.is_ascii() || character.is_ascii_control() || character.is_ascii_whitespace()
        }) {
            return Err(());
        }
        let authority = url.strip_prefix("http://").ok_or(())?;
        if url.contains(['?', '#']) {
            return Err(());
        }
        let authority = authority.split('/').next().ok_or(())?;
        if authority.is_empty() || authority.contains('@') || authority.contains('#') {
            return Err(());
        }
        let (host, port) = authority.rsplit_once(':').unwrap_or((authority, "80"));
        if host.is_empty() || host.contains(['[', ']']) || port.parse::<u16>().is_err() {
            return Err(());
        }
        Ok(())
    }

    pub(super) fn host_port(url: &str) -> Result<(&str, u16), String> {
        let authority = url
            .strip_prefix("http://")
            .ok_or_else(|| "only http:// URLs are supported".to_owned())?
            .split('/')
            .next()
            .unwrap_or_default();
        let (host, port) = authority.rsplit_once(':').unwrap_or((authority, "80"));
        if host.is_empty() || host.contains(['[', ']']) {
            return Err("IPv6 URL literals are not supported".into());
        }
        let port = port
            .parse::<u16>()
            .map_err(|_| format!("invalid HTTP port: {port}"))?;
        Ok((host, port))
    }

    pub(super) fn path(url: &str, command: &str) -> String {
        let base_path = url
            .strip_prefix("http://")
            .and_then(|rest| rest.split_once('/').map(|(_, path)| path))
            .unwrap_or_default();
        format!("/{}/api/rpc/{command}", base_path.trim_end_matches('/')).replace("//api", "/api")
    }
}

async fn http_post(base_url: &str, command: &str, payload: &Value) -> Result<Value, String> {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpStream;
    use tokio::time::{Duration, timeout};

    let (host, port) = url::host_port(base_url)?;
    let path = url::path(base_url, command);
    let body = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
    let operation = async {
        let mut stream = TcpStream::connect((host, port))
            .await
            .map_err(|error| format!("cannot connect to {host}:{port}: {error}"))?;
        let mut request = format!(
            "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        if let Some(token) = api_token_from_env()? {
            write!(request, "Authorization: Bearer {token}\r\n").unwrap();
        }
        request.push_str("\r\n");
        stream
            .write_all(request.as_bytes())
            .await
            .map_err(|error| format!("HTTP request failed: {error}"))?;
        stream
            .write_all(&body)
            .await
            .map_err(|error| format!("HTTP request failed: {error}"))?;
        let response = read_limited_response(&mut stream, MAX_HTTP_RESPONSE_BYTES).await?;
        parse_http_response(&response)
    };
    timeout(Duration::from_secs(HTTP_TIMEOUT_SECS), operation)
        .await
        .map_err(|_| format!("HTTP request timed out after {HTTP_TIMEOUT_SECS} seconds"))?
}

fn api_token_from_env() -> Result<Option<String>, String> {
    match std::env::var("DUPESIFT_API_TOKEN") {
        Ok(token) if token.is_empty() => Ok(None),
        Ok(token) => validate_api_token(&token).map(|token| Some(token.to_owned())),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err("DUPESIFT_API_TOKEN must contain valid UTF-8".into())
        }
    }
}

fn validate_api_token(token: &str) -> Result<&str, String> {
    if token.is_empty()
        || token.chars().any(|character| {
            !character.is_ascii() || character.is_ascii_control() || character.is_ascii_whitespace()
        })
    {
        return Err(
            "DUPESIFT_API_TOKEN must be non-empty ASCII without whitespace or control characters"
                .into(),
        );
    }
    Ok(token)
}

async fn read_limited_response(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
    limit: usize,
) -> Result<Vec<u8>, String> {
    use tokio::io::AsyncReadExt;

    let mut response = Vec::new();
    let read_limit = u64::try_from(limit.saturating_add(1))
        .map_err(|_| "HTTP response limit is too large".to_owned())?;
    reader
        .take(read_limit)
        .read_to_end(&mut response)
        .await
        .map_err(|error| format!("HTTP response failed: {error}"))?;
    if response.len() > limit {
        return Err(format!("HTTP response exceeds {limit} bytes"));
    }
    Ok(response)
}

fn parse_http_response(response: &[u8]) -> Result<Value, String> {
    let header_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "invalid HTTP response headers".to_owned())?;
    let headers = std::str::from_utf8(&response[..header_end])
        .map_err(|_| "invalid HTTP response headers".to_owned())?;
    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "invalid HTTP status line".to_owned())?;
    let mut body = &response[header_end + 4..];
    if headers.lines().any(|line| {
        line.split_once(':').is_some_and(|(name, value)| {
            name.eq_ignore_ascii_case("transfer-encoding")
                && value.trim().eq_ignore_ascii_case("chunked")
        })
    }) {
        let mut decoded = Vec::new();
        loop {
            let line_end = body
                .windows(2)
                .position(|window| window == b"\r\n")
                .ok_or_else(|| "invalid chunked HTTP response".to_owned())?;
            let size = usize::from_str_radix(
                std::str::from_utf8(&body[..line_end])
                    .map_err(|_| "invalid chunked HTTP response".to_owned())?
                    .split(';')
                    .next()
                    .unwrap_or_default(),
                16,
            )
            .map_err(|_| "invalid chunked HTTP response".to_owned())?;
            body = &body[line_end + 2..];
            if size == 0 {
                body = &decoded;
                break;
            }
            // A size near usize::MAX would overflow `size + 2` (panic or wrap) instead of erroring.
            let Some(end) = size.checked_add(2) else {
                return Err("invalid chunked HTTP response".into());
            };
            if body.len() < end || &body[size..end] != b"\r\n" {
                return Err("truncated chunked HTTP response".into());
            }
            decoded.extend_from_slice(&body[..size]);
            body = &body[end..];
        }
        return parse_status_body(status, body);
    }
    parse_status_body(status, body)
}

fn parse_status_body(status: u16, body: &[u8]) -> Result<Value, String> {
    if status == 401 {
        return Err("HTTP 401 Unauthorized; set DUPESIFT_API_TOKEN".into());
    }
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}: {}", String::from_utf8_lossy(body)));
    }
    serde_json::from_slice(body).map_err(|error| format!("invalid JSON response: {error}"))
}

async fn run(base_url: &str, command: Command) -> Result<String, String> {
    match command {
        Command::Status => {
            let progress: ProgressSnapshot =
                serde_json::from_value(http_post(base_url, "daemon_progress", &Value::Null).await?)
                    .map_err(|error| format!("invalid daemon_progress response: {error}"))?;
            let engine = http_post(base_url, "engine_status", &Value::Null).await?;
            serde_json::to_string_pretty(&serde_json::json!({
                "progress": progress,
                "engine": engine,
            }))
            .map_err(|error| error.to_string())
        }
        Command::Groups { format, strict } => {
            let groups = list_groups_consistently(base_url, strict).await?;
            match format {
                OutputFormat::Json => {
                    serde_json::to_string_pretty(&groups).map_err(|error| error.to_string())
                }
                OutputFormat::Csv => Ok(groups_to_csv(&groups)),
            }
        }
        Command::Rescan { path } => {
            http_post(
                base_url,
                "rescan_directory",
                &serde_json::json!({ "path": path }),
            )
            .await?;
            Ok("rescan request accepted".into())
        }
    }
}

async fn list_groups_consistently(
    base_url: &str,
    strict: bool,
) -> Result<Vec<ClusterSummary>, String> {
    let mut last_complete_attempt = None;
    for _ in 0..MAX_GROUP_PAGINATION_RETRIES {
        let revision = groups_revision(base_url).await?;
        let mut groups: Vec<ClusterSummary> = Vec::new();
        let mut offset = 0_u32;
        loop {
            let page = http_post(
                base_url,
                "list_clusters",
                &serde_json::json!({
                    "trust": null,
                    "review": null,
                    "limit": PAGE_SIZE,
                    "offset": offset
                }),
            )
            .await?;
            let page: Vec<ClusterSummary> = serde_json::from_value(page)
                .map_err(|error| format!("invalid list_clusters response: {error}"))?;
            let count = u32::try_from(page.len())
                .map_err(|_| "list_clusters page is too large".to_owned())?;
            groups.extend(page);
            if count < PAGE_SIZE {
                break;
            }
            offset = offset
                .checked_add(count)
                .ok_or_else(|| "list_clusters offset overflow".to_owned())?;
        }
        last_complete_attempt = Some(groups.clone());
        if groups_revision(base_url).await? == revision {
            return Ok(groups);
        }
    }
    if strict {
        return Err(format!(
            "groups revision changed during {MAX_GROUP_PAGINATION_RETRIES} pagination attempts"
        ));
    }
    eprintln!(
        "dupesift: warning: groups revision kept changing; returning the last complete result"
    );
    Ok(last_complete_attempt.unwrap_or_default())
}

async fn groups_revision(base_url: &str) -> Result<u64, String> {
    let progress = http_post(base_url, "daemon_progress", &Value::Null).await?;
    progress
        .get("groups_revision")
        .and_then(Value::as_u64)
        .ok_or_else(|| "invalid daemon_progress response: missing groups_revision".into())
}

fn groups_to_csv(groups: &[ClusterSummary]) -> String {
    let mut csv = String::from(
        "cluster_id,trust,review_status,file_id,path,size_bytes,duration_ms,is_best\n",
    );
    for group in groups {
        for member in &group.members {
            let file = &member.file;
            let _ = writeln!(
                csv,
                "{},{},{},{},{},{},{},{}",
                group.cluster_id,
                // These fieldless protocol enums serialize as strings.
                serde_json::json!(group.representative_trust)
                    .as_str()
                    .expect("TrustLevel serializes as a string"),
                serde_json::json!(group.review_status)
                    .as_str()
                    .expect("ReviewStatus serializes as a string"),
                file.file_id,
                csv_field(&file.path),
                file.size_bytes,
                file.duration_ms
                    .map_or(String::new(), |value| value.to_string()),
                file.is_best,
            );
        }
    }
    csv
}

fn csv_field(value: &str) -> String {
    let escaped;
    let value = if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        escaped = format!("'{value}");
        escaped.as_str()
    } else {
        value
    };
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match parse_args(&args) {
        Ok((url, command)) => run(&url, command).await,
        Err(error) => Err(error),
    };
    match result {
        Ok(output) => println!("{output}"),
        Err(error) => {
            eprintln!("dupesift: {error}");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests;
