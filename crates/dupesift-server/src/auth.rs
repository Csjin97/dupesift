use axum::{
    Json,
    extract::{ConnectInfo, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::RwLock;

pub const SESSION_COOKIE_NAME: &str = "dupesift_session";
pub const SESSION_DURATION: Duration = Duration::from_secs(7 * 24 * 3600); // 7 days
pub const CSRF_HEADER_NAME: &str = "x-dupesift-request";

/// Timing-safe comparison: both inputs become fixed 32-byte digests, so neither length nor the
/// first differing byte shows in the timing, and `blake3::Hash` equality is constant-time.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    blake3::hash(a) == blake3::hash(b)
}

/// Generates a cryptographically secure 256-bit random session id as 64 hex characters.
pub fn generate_session_id() -> String {
    let mut bytes = [0u8; 32];
    if let Err(e) = getrandom::fill(&mut bytes) {
        panic!("Cryptographic RNG failed: {e}");
    }
    let mut hex = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}

#[derive(Clone, Debug)]
pub struct Session {
    pub expires_at: Instant,
}

impl Session {
    pub fn new(duration: Duration) -> Self {
        let now = Instant::now();
        Self {
            expires_at: now + duration,
        }
    }

    pub fn is_expired(&self) -> bool {
        Instant::now() >= self.expires_at
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TrustedProxyNetwork {
    V4 { network: u32, prefix: u8 },
    V6 { network: u128, prefix: u8 },
}

fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or(IpAddr::V6(ip), IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

impl TrustedProxyNetwork {
    fn parse(value: &str) -> Result<Self, String> {
        let (address, prefix) = if let Some((address, prefix)) = value.trim().split_once('/') {
            let address = address
                .parse::<IpAddr>()
                .map_err(|_| format!("invalid trusted proxy address: {address}"))?;
            let prefix = prefix
                .parse::<u8>()
                .map_err(|_| format!("invalid trusted proxy prefix: {prefix}"))?;
            (address, prefix)
        } else {
            let address = value
                .trim()
                .parse::<IpAddr>()
                .map_err(|_| format!("invalid trusted proxy address: {}", value.trim()))?;
            let prefix = match address {
                IpAddr::V4(_) => 32,
                IpAddr::V6(_) => 128,
            };
            (address, prefix)
        };

        match address {
            IpAddr::V4(address) => {
                if prefix > 32 {
                    return Err(format!("IPv4 trusted proxy prefix exceeds 32: {prefix}"));
                }
                Ok(Self::V4 {
                    network: u32::from(address),
                    prefix,
                })
            }
            IpAddr::V6(address) => {
                if prefix > 128 {
                    return Err(format!("IPv6 trusted proxy prefix exceeds 128: {prefix}"));
                }
                Ok(Self::V6 {
                    network: u128::from(address),
                    prefix,
                })
            }
        }
    }

    fn contains(&self, ip: IpAddr) -> bool {
        match (self, ip) {
            (Self::V4 { network, prefix }, IpAddr::V4(ip)) => {
                let shift = 32 - usize::from(*prefix);
                let mask = if shift == 32 { 0 } else { u32::MAX << shift };
                (u32::from(ip) & mask) == (network & mask)
            }
            (Self::V6 { network, prefix }, IpAddr::V6(ip)) => {
                let shift = 128 - usize::from(*prefix);
                let mask = if shift == 128 { 0 } else { u128::MAX << shift };
                (u128::from(ip) & mask) == (network & mask)
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrustedProxies {
    networks: Vec<TrustedProxyNetwork>,
}

impl Default for TrustedProxies {
    fn default() -> Self {
        Self {
            networks: vec![
                TrustedProxyNetwork::V4 {
                    network: u32::from(std::net::Ipv4Addr::LOCALHOST),
                    prefix: 8,
                },
                TrustedProxyNetwork::V6 {
                    network: u128::from(std::net::Ipv6Addr::LOCALHOST),
                    prefix: 128,
                },
            ],
        }
    }
}

impl TrustedProxies {
    pub fn parse(value: &str) -> Result<Self, String> {
        let networks = value
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(TrustedProxyNetwork::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if networks.is_empty() {
            return Err("DUPESIFT_TRUSTED_PROXIES must contain at least one CIDR or IP".into());
        }
        Ok(Self { networks })
    }

    pub fn from_environment(value: Option<&str>) -> Result<Self, String> {
        match value {
            Some(value) if !value.trim().is_empty() => Self::parse(value),
            _ => Ok(Self::default()),
        }
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = normalize_ip(ip);
        self.networks.iter().any(|network| network.contains(ip))
    }
}

#[derive(Debug)]
struct RateLimitEntry {
    failed_count: u32,
    blocked_until: Option<Instant>,
    last_attempt: Instant,
    generation: u64,
}

#[derive(Debug)]
pub struct RateLimiter {
    entries: HashMap<IpAddr, RateLimitEntry>,
    eviction_order: VecDeque<(IpAddr, u64)>,
    next_generation: u64,
    operations_since_prune: usize,
    last_pruned: Instant,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            eviction_order: VecDeque::new(),
            next_generation: 0,
            operations_since_prune: 0,
            last_pruned: Instant::now(),
        }
    }
}

impl RateLimiter {
    const MAX_ATTEMPTS_BEFORE_BLOCK: u32 = 5;
    const MAX_ENTRIES: usize = 10_000;
    const PRUNE_INTERVAL: Duration = Duration::from_secs(60);
    const PRUNE_EVERY_OPERATIONS: usize = 1_024;

    pub fn check(&mut self, ip: &IpAddr) -> Result<(), Duration> {
        let now = Instant::now();
        self.prune_if_due(now);

        if let Some(entry) = self.entries.get(ip)
            && let Some(blocked_until) = entry.blocked_until
            && now < blocked_until
        {
            return Err(blocked_until - now);
        }
        Ok(())
    }

    pub fn record_failure(&mut self, ip: IpAddr) {
        let now = Instant::now();
        self.prune_if_due(now);
        if !self.entries.contains_key(&ip) {
            if self.entries.len() >= Self::MAX_ENTRIES {
                self.evict_oldest();
            }
            if self.entries.len() >= Self::MAX_ENTRIES {
                tracing::warn!(ip = %ip, "rate limiter entry cap reached; dropping new failure");
                return;
            }
            self.next_generation = self.next_generation.wrapping_add(1);
            let generation = self.next_generation;
            self.entries.insert(
                ip,
                RateLimitEntry {
                    failed_count: 0,
                    blocked_until: None,
                    last_attempt: now,
                    generation,
                },
            );
            self.eviction_order.push_back((ip, generation));
        }
        let entry = self
            .entries
            .get_mut(&ip)
            .expect("entry was inserted above or already existed");

        entry.failed_count += 1;
        entry.last_attempt = now;

        if entry.failed_count >= Self::MAX_ATTEMPTS_BEFORE_BLOCK {
            let block_secs = match entry.failed_count {
                5 => 30,
                6 => 60,
                _ => 300,
            };
            entry.blocked_until = Some(now + Duration::from_secs(block_secs));
        }
    }

    pub fn record_success(&mut self, ip: &IpAddr) {
        self.entries.remove(ip);
    }

    fn prune_if_due(&mut self, now: Instant) {
        self.operations_since_prune = self.operations_since_prune.saturating_add(1);
        if now.saturating_duration_since(self.last_pruned) < Self::PRUNE_INTERVAL
            && self.operations_since_prune < Self::PRUNE_EVERY_OPERATIONS
        {
            return;
        }
        self.prune(now);
        self.operations_since_prune = 0;
        self.last_pruned = now;
    }

    fn evict_oldest(&mut self) {
        while let Some((ip, generation)) = self.eviction_order.pop_front() {
            if self
                .entries
                .get(&ip)
                .is_some_and(|entry| entry.generation == generation)
            {
                self.entries.remove(&ip);
                return;
            }
        }
    }

    fn prune(&mut self, now: Instant) {
        let one_hour = Duration::from_secs(3600);
        self.entries.retain(|_, entry| {
            if let Some(blocked) = entry.blocked_until
                && now < blocked
            {
                return true;
            }
            now.duration_since(entry.last_attempt) < one_hour
        });
        // Drop queue slots of pruned entries so the eviction queue stays bounded by the map.
        let entries = &self.entries;
        self.eviction_order.retain(|(ip, generation)| {
            entries
                .get(ip)
                .is_some_and(|entry| entry.generation == *generation)
        });
    }
}

#[derive(Clone)]
pub struct AuthState {
    api_token: Arc<Option<String>>,
    sessions: Arc<RwLock<HashMap<String, Session>>>,
    rate_limiter: Arc<Mutex<RateLimiter>>,
    trusted_proxies: Arc<TrustedProxies>,
    warned_untrusted_forwarders: Arc<Mutex<HashSet<IpAddr>>>,
}

impl Default for AuthState {
    fn default() -> Self {
        Self::new(None)
    }
}

impl AuthState {
    pub fn new(api_token: Option<String>) -> Self {
        let trimmed = api_token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        Self {
            api_token: Arc::new(trimmed),
            sessions: Arc::new(RwLock::new(HashMap::new())),
            rate_limiter: Arc::new(Mutex::new(RateLimiter::default())),
            trusted_proxies: Arc::new(TrustedProxies::default()),
            warned_untrusted_forwarders: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn with_trusted_proxies(mut self, trusted_proxies: TrustedProxies) -> Self {
        self.trusted_proxies = Arc::new(trusted_proxies);
        self
    }

    pub fn warn_if_untrusted_forwarded_for_once(
        &self,
        peer_ip: IpAddr,
        headers: &HeaderMap,
    ) -> bool {
        let peer_ip = normalize_ip(peer_ip);
        if peer_ip.is_loopback()
            || self.trusted_proxies.contains(peer_ip)
            || !headers.contains_key("x-forwarded-for")
        {
            return false;
        }
        let mut warned = self
            .warned_untrusted_forwarders
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Peers are real TCP sources; still keep the set bounded.
        if warned.len() >= 1_024 || !warned.insert(peer_ip) {
            return false;
        }
        tracing::warn!(
            peer = %peer_ip,
            "ignoring X-Forwarded-For from an untrusted non-loopback peer"
        );
        true
    }

    pub fn api_token(&self) -> Option<&str> {
        self.api_token.as_deref()
    }

    pub fn is_token_match(&self, candidate: Option<&str>) -> bool {
        match (self.api_token.as_deref(), candidate) {
            (Some(expected), Some(cand)) => {
                constant_time_eq(cand.trim().as_bytes(), expected.as_bytes())
            }
            _ => false,
        }
    }

    pub async fn create_session(&self) -> String {
        let session_id = generate_session_id();
        let session = Session::new(SESSION_DURATION);
        let mut map = self.sessions.write().await;
        // Prune expired sessions while holding the write lock
        map.retain(|_, s| !s.is_expired());
        map.insert(session_id.clone(), session);
        session_id
    }

    pub async fn validate_session(&self, session_id: &str) -> bool {
        let map = self.sessions.read().await;
        if let Some(session) = map.get(session_id) {
            !session.is_expired()
        } else {
            false
        }
    }

    pub async fn revoke_session(&self, session_id: &str) {
        let mut map = self.sessions.write().await;
        map.remove(session_id);
    }

    /// Single unified auth check function used by every protected route.
    ///
    /// - If no API token is configured, requests are allowed unconditionally (loopback/default).
    /// - If an API token is configured:
    ///   - Bearer token in Authorization header is validated via constant-time comparison.
    ///     Bearer requests bypass CSRF checks (CLI / direct API callers keep working).
    ///   - Or a valid in-memory session cookie is validated.
    ///     State-changing requests (POST, PUT, DELETE, PATCH) authenticated by cookie must carry
    ///     the custom CSRF header `X-dupesift-Request`.
    pub async fn check(&self, headers: &HeaderMap, method: &Method) -> Result<AuthKind, AuthError> {
        if self.api_token().is_none() {
            // No token configured: allow access as loopback/unprotected
            return Ok(AuthKind::None);
        }

        // 1. Try Bearer auth
        if let Some(auth_val) = headers
            .get(header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            && let Some(candidate) = auth_val.strip_prefix("Bearer ")
            && self.is_token_match(Some(candidate))
        {
            return Ok(AuthKind::Bearer);
        }

        // 2. Try Cookie auth
        if let Some(session_id) = extract_session_cookie(headers)
            && self.validate_session(&session_id).await
        {
            if is_state_changing(method) && !is_csrf_valid(headers) {
                return Err(AuthError::CsrfForbidden);
            }
            return Ok(AuthKind::Session);
        }

        Err(AuthError::Unauthorized)
    }
}

impl From<Option<String>> for AuthState {
    fn from(token: Option<String>) -> Self {
        AuthState::new(token)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    None,
    Bearer,
    Session,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    Unauthorized,
    CsrfForbidden,
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        match self {
            AuthError::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({
                    "error": "Unauthorized: valid Bearer token or session required",
                    "code": "UNAUTHORIZED",
                })),
            )
                .into_response(),
            AuthError::CsrfForbidden => (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "Forbidden: missing required CSRF header X-dupesift-Request",
                    "code": "CSRF_REQUIRED",
                })),
            )
                .into_response(),
        }
    }
}

pub fn is_state_changing(method: &Method) -> bool {
    *method == Method::POST
        || *method == Method::PUT
        || *method == Method::DELETE
        || *method == Method::PATCH
}

pub fn is_csrf_valid(headers: &HeaderMap) -> bool {
    headers
        .get(CSRF_HEADER_NAME)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .is_some_and(|val| !val.is_empty())
}

pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    let cookie_header = headers.get(header::COOKIE)?.to_str().ok()?;
    for part in cookie_header.split(';') {
        let mut parts = part.splitn(2, '=');
        if let (Some(k), Some(v)) = (parts.next(), parts.next())
            && k.trim() == SESSION_COOKIE_NAME
        {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

pub fn is_request_secure(headers: &HeaderMap, uri: &Uri) -> bool {
    if uri.scheme_str() == Some("https") {
        return true;
    }
    if let Some(proto) = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        && proto
            .split(',')
            .next()
            .map(str::trim)
            .is_some_and(|p| p.eq_ignore_ascii_case("https"))
    {
        return true;
    }
    if let Some(ssl) = headers.get("x-forwarded-ssl").and_then(|v| v.to_str().ok())
        && ssl.trim().eq_ignore_ascii_case("on")
    {
        return true;
    }
    if let Some(scheme) = headers
        .get("x-forwarded-scheme")
        .and_then(|v| v.to_str().ok())
        && scheme.trim().eq_ignore_ascii_case("https")
    {
        return true;
    }
    false
}

#[cfg(test)]
fn extract_client_ip(peer_ip: IpAddr, headers: &HeaderMap) -> IpAddr {
    extract_client_ip_from_trusted_proxy(peer_ip, headers, &TrustedProxies::default())
}

pub fn extract_client_ip_from_trusted_proxy(
    peer_ip: IpAddr,
    headers: &HeaderMap,
    trusted_proxies: &TrustedProxies,
) -> IpAddr {
    if trusted_proxies.contains(peer_ip) {
        if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
            for candidate in xff.split(',').rev().map(str::trim) {
                let Ok(ip) = parse_forwarded_ip(candidate) else {
                    return normalize_ip(peer_ip);
                };
                if !trusted_proxies.contains(ip) {
                    return ip;
                }
            }
        }
        if let Some(real_ip) = headers.get("x-real-ip").and_then(|v| v.to_str().ok())
            && let Ok(ip) = parse_forwarded_ip(real_ip)
        {
            return ip;
        }
    }
    peer_ip
}

fn parse_forwarded_ip(value: &str) -> Result<IpAddr, std::net::AddrParseError> {
    let value = value.trim();
    if let Ok(ip) = value.parse::<IpAddr>() {
        return Ok(normalize_ip(ip));
    }
    if let Ok(socket) = value.parse::<SocketAddr>() {
        return Ok(normalize_ip(socket.ip()));
    }
    if let Some(inner) = value
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
    {
        return inner.parse::<IpAddr>().map(normalize_ip);
    }
    value.parse::<IpAddr>().map(normalize_ip)
}

pub fn build_session_cookie(session_id: &str, is_secure: bool) -> String {
    let secure_attr = if is_secure { "; Secure" } else { "" };
    let max_age = SESSION_DURATION.as_secs();
    format!(
        "{SESSION_COOKIE_NAME}={session_id}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age}{secure_attr}"
    )
}

pub fn build_logout_cookie(is_secure: bool) -> String {
    let secure_attr = if is_secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE_NAME}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0{secure_attr}")
}

/// Request guard in front of every route.
///
/// - Without an API token the server only binds to loopback (`ServerConfig::validate`), so a
///   request whose `Host` is a DNS name other than `localhost` or a configured
///   `DUPESIFT_ALLOWED_ORIGINS` host came through DNS rebinding: a page on that name could read
///   thumbnails (private video frames) and status with plain same-origin GETs. Rejected with 403,
///   as is a request without a readable `Host`.
/// - With an API token, wrong Bearer authentication and failed login attempts share one limit.
///   A blocked IP receives 429 on every `/api/*` request, including cookie-only requests, while
///   health and static routes remain available.
pub async fn guard_requests(
    State(auth): State<AuthState>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    if let Some(peer) = peer {
        auth.warn_if_untrusted_forwarded_for_once(peer, req.headers());
    }

    if auth.api_token().is_none() {
        // Fail closed: a missing or non-UTF-8 `Host` cannot be shown to be a loopback name.
        // HTTP/2 carries the host in the URI authority instead of a `Host` header.
        let host = match req.headers().get(header::HOST) {
            Some(value) => value.to_str().ok(),
            None => req
                .uri()
                .authority()
                .map(axum::http::uri::Authority::as_str),
        };
        if !host.is_some_and(|host| is_trusted_tokenless_host(host, custom_origins())) {
            tracing::warn!(
                "blocked tokenless request for an untrusted Host (possible DNS rebinding)"
            );
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "Forbidden: untrusted Host header",
                    "code": "HOST_FORBIDDEN",
                })),
            )
                .into_response();
        }
        return next.run(req).await;
    }

    if !req.uri().path().starts_with("/api/") {
        return next.run(req).await;
    }

    let bearer = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if let Some(peer) = peer {
        let client_ip =
            extract_client_ip_from_trusted_proxy(peer, req.headers(), &auth.trusted_proxies);
        let mut limiter = auth
            .rate_limiter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(retry_after) = limiter.check(&client_ip) {
            drop(limiter);
            tracing::warn!(ip = %client_ip, "Blocked authenticated API request due to rate limit");
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry_after.as_secs().to_string())],
                Json(serde_json::json!({
                    "error": "Too many failed authentication attempts. Please try again later.",
                    "code": "AUTH_RATE_LIMITED",
                })),
            )
                .into_response();
        }
        if let Some(candidate) = bearer {
            if auth.is_token_match(Some(candidate)) {
                limiter.record_success(&client_ip);
            } else {
                limiter.record_failure(client_ip);
                drop(limiter);
                tracing::warn!(ip = %client_ip, "Failed bearer authentication: invalid token");
            }
        }
    }
    next.run(req).await
}

fn custom_origins() -> Option<&'static str> {
    static CUSTOM_ORIGINS: std::sync::LazyLock<Option<String>> =
        std::sync::LazyLock::new(|| std::env::var("DUPESIFT_ALLOWED_ORIGINS").ok());
    CUSTOM_ORIGINS.as_deref()
}

/// `localhost`, an IP literal (rebinding needs a DNS name), or the host of an origin listed in
/// `DUPESIFT_ALLOWED_ORIGINS` (a local reverse proxy forwarding its own name).
pub(crate) fn is_trusted_tokenless_host(host: &str, custom_origins: Option<&str>) -> bool {
    let Ok(authority) = host.trim().parse::<axum::http::uri::Authority>() else {
        return false;
    };
    let name = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']');
    if name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok() {
        return true;
    }
    custom_origins.is_some_and(|configured| {
        configured
            .split(',')
            .filter_map(|origin| origin.trim().parse::<Uri>().ok())
            .filter_map(|uri| uri.host().map(str::to_owned))
            .any(|allowed| allowed.eq_ignore_ascii_case(name))
    })
}

#[derive(serde::Deserialize)]
pub struct LoginPayload {
    pub token: String,
}

pub async fn handle_login(
    State(state): State<crate::bootstrap::BootstrapState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    uri: Uri,
    Json(payload): Json<LoginPayload>,
) -> Response {
    let client_ip =
        extract_client_ip_from_trusted_proxy(peer_addr.ip(), &headers, &state.auth.trusted_proxies);

    // Keep the check and outcome together so parallel attempts cannot bypass the limit.
    {
        let mut limiter = state
            .auth
            .rate_limiter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(retry_after) = limiter.check(&client_ip) {
            tracing::warn!(ip = %client_ip, "Blocked login attempt due to rate limit");
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, retry_after.as_secs().to_string())],
                Json(serde_json::json!({
                    "error": "Too many failed login attempts. Please try again later.",
                    "code": "LOGIN_RATE_LIMITED",
                })),
            )
                .into_response();
        }
        if state.auth.api_token().is_none() {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "Authentication is not configured on this server",
                    "code": "AUTH_NOT_CONFIGURED",
                })),
            )
                .into_response();
        }

        if !state.auth.is_token_match(Some(&payload.token)) {
            limiter.record_failure(client_ip);
            tracing::warn!(ip = %client_ip, "Failed login attempt: invalid token");
            return (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({
                    "error": "Invalid API token",
                    "code": "INVALID_TOKEN",
                })),
            )
                .into_response();
        }
        limiter.record_success(&client_ip);
    }

    // Success: clear rate limiter, create session, set cookie.
    // NOTE: We deliberately never log the token or session id.
    let session_id = state.auth.create_session().await;
    let is_secure = is_request_secure(&headers, &uri);
    let cookie_str = build_session_cookie(&session_id, is_secure);

    tracing::info!(ip = %client_ip, "Successful web login");

    let mut resp = (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "ok"
        })),
    )
        .into_response();

    if let Ok(cookie_val) = HeaderValue::from_str(&cookie_str) {
        resp.headers_mut().insert(header::SET_COOKIE, cookie_val);
    }

    resp
}

pub async fn handle_logout(
    State(state): State<crate::bootstrap::BootstrapState>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Some(session_id) = extract_session_cookie(&headers) {
        state.auth.revoke_session(&session_id).await;
    }

    let is_secure = is_request_secure(&headers, &uri);
    let cookie_str = build_logout_cookie(is_secure);

    let mut resp = (
        StatusCode::OK,
        Json(serde_json::json!({
            "status": "logged_out"
        })),
    )
        .into_response();

    if let Ok(cookie_val) = HeaderValue::from_str(&cookie_str) {
        resp.headers_mut().insert(header::SET_COOKIE, cookie_val);
    }

    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn old_cookie_and_csrf_names_cannot_authenticate() {
        let auth = AuthState::new(Some("synthetic-token".into()));
        let session = auth.create_session().await;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            format!("vidcull_session={session}").parse().unwrap(),
        );
        assert!(matches!(
            auth.check(&headers, &Method::GET).await,
            Err(AuthError::Unauthorized)
        ));
        headers.insert(
            header::COOKIE,
            format!("dupesift_session={session}").parse().unwrap(),
        );
        headers.insert("x-vidcull-request", HeaderValue::from_static("1"));
        assert!(matches!(
            auth.check(&headers, &Method::POST).await,
            Err(AuthError::CsrfForbidden)
        ));
        headers.insert("x-dupesift-request", HeaderValue::from_static("1"));
        assert!(matches!(
            auth.check(&headers, &Method::POST).await,
            Ok(AuthKind::Session)
        ));
    }

    #[test]
    fn session_cookie_uses_session_duration() {
        for secure in [false, true] {
            assert!(
                build_session_cookie("synthetic-session", secure)
                    .contains(&format!("Max-Age={}", SESSION_DURATION.as_secs()))
            );
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn parallel_failed_logins_are_limited() {
        let state = crate::bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new())
            .with_auth(AuthState::new(Some("synthetic-token".into())));
        let barrier = Arc::new(tokio::sync::Barrier::new(32));
        let mut tasks = Vec::new();
        for _ in 0..32 {
            let state = state.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                handle_login(
                    State(state),
                    ConnectInfo("198.51.100.1:1234".parse().unwrap()),
                    HeaderMap::new(),
                    Uri::from_static("/api/login"),
                    Json(LoginPayload {
                        // Keep comparisons overlapping across workers to expose split locks.
                        token: "x".repeat(64 * 1024),
                    }),
                )
                .await
                .status()
            }));
        }
        let mut failures = 0;
        for task in tasks {
            match task.await.unwrap() {
                StatusCode::UNAUTHORIZED => failures += 1,
                StatusCode::TOO_MANY_REQUESTS => {}
                status => panic!("unexpected login status: {status}"),
            }
        }
        assert_eq!(failures, RateLimiter::MAX_ATTEMPTS_BEFORE_BLOCK);
    }

    #[test]
    fn test_constant_time_eq() {
        assert!(constant_time_eq(b"secret_token_123", b"secret_token_123"));
        assert!(!constant_time_eq(b"secret_token_123", b"secret_token_124"));
        assert!(!constant_time_eq(b"secret_token_123", b"secret"));
        assert!(!constant_time_eq(b"", b"secret"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn test_session_id_format() {
        let id1 = generate_session_id();
        let id2 = generate_session_id();
        assert_eq!(id1.len(), 64);
        assert_eq!(id2.len(), 64);
        assert_ne!(id1, id2);
        assert!(id1.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn client_ip_uses_last_forwarded_entry_from_loopback_proxy() {
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let mut headers = HeaderMap::new();
        // A client-forged first entry must not be trusted; the proxy appended the real one last.
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("1.2.3.4, 203.0.113.7"),
        );
        assert_eq!(
            extract_client_ip(loopback, &headers),
            "203.0.113.7".parse::<IpAddr>().unwrap()
        );
        let remote: IpAddr = "198.51.100.9".parse().unwrap();
        assert_eq!(extract_client_ip(remote, &headers), remote);
    }

    #[test]
    fn configured_proxy_cidr_is_required_for_forwarded_client_ip() {
        let proxy: IpAddr = "172.20.4.8".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("198.51.100.42, 172.20.9.4"),
        );
        assert_eq!(extract_client_ip(proxy, &headers), proxy);

        let trusted = TrustedProxies::parse("172.16.0.0/12").unwrap();
        assert_eq!(
            extract_client_ip_from_trusted_proxy(proxy, &headers, &trusted),
            "198.51.100.42".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn forwarded_chain_stops_at_first_malformed_entry() {
        let loopback: IpAddr = "127.0.0.1".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            HeaderValue::from_static("198.51.100.42, malformed"),
        );

        assert_eq!(extract_client_ip(loopback, &headers), loopback);
    }

    #[test]
    fn forwarded_chain_accepts_socket_addresses() {
        let proxy: IpAddr = "10.1.2.3".parse().unwrap();
        let trusted = TrustedProxies::parse("10.0.0.0/8,172.16.0.0/12").unwrap();
        for forwarded in [
            "198.51.100.42:8443, 10.2.3.4:443",
            "[2001:db8::42]:8443, 172.16.2.5:443",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert("x-forwarded-for", HeaderValue::from_str(forwarded).unwrap());
            assert_eq!(
                extract_client_ip_from_trusted_proxy(proxy, &headers, &trusted),
                parse_forwarded_ip(forwarded.split(',').next().unwrap()).unwrap()
            );
        }
    }

    #[test]
    fn ipv4_mapped_ipv6_matches_ipv4_trusted_proxy_cidr() {
        let peer: IpAddr = "::ffff:172.20.4.8".parse().unwrap();
        let trusted = TrustedProxies::parse("172.16.0.0/12").unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("198.51.100.8"));

        assert_eq!(
            extract_client_ip_from_trusted_proxy(peer, &headers, &trusted),
            "198.51.100.8".parse::<IpAddr>().unwrap()
        );
    }

    #[test]
    fn trusted_proxy_parser_rejects_invalid_cidrs() {
        for invalid in ["", "172.16.0.0/33", "proxy.example/24", "not-an-address"] {
            assert!(TrustedProxies::parse(invalid).is_err(), "{invalid}");
        }
        assert!(TrustedProxies::parse("10.0.0.0/8,::1").is_ok());
    }

    #[test]
    fn untrusted_forwarded_for_warning_is_emitted_once_per_peer() {
        let auth = AuthState::new(Some("synthetic-token".into()));
        let peer: IpAddr = "198.51.100.90".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.9"));

        assert!(auth.warn_if_untrusted_forwarded_for_once(peer, &headers));
        assert!(!auth.warn_if_untrusted_forwarded_for_once(peer, &headers));
    }

    #[test]
    fn prune_drops_eviction_queue_slots_of_expired_entries() {
        let mut limiter = RateLimiter::default();
        for last in 1..=50u8 {
            limiter.record_failure(IpAddr::from([198, 51, 100, last]));
        }
        assert_eq!(limiter.eviction_order.len(), 50);
        limiter.prune(Instant::now() + Duration::from_secs(2 * 3600));
        assert!(limiter.entries.is_empty());
        assert!(limiter.eviction_order.is_empty());
    }

    #[test]
    fn test_rate_limiter_backoff() {
        let mut limiter = RateLimiter::default();
        let ip = "192.168.1.100".parse().unwrap();

        for _ in 0..4 {
            assert!(limiter.check(&ip).is_ok());
            limiter.record_failure(ip);
        }

        // 5th failure triggers block
        assert!(limiter.check(&ip).is_ok());
        limiter.record_failure(ip);
        assert!(limiter.check(&ip).is_err());

        // Success clears the block
        limiter.record_success(&ip);
        assert!(limiter.check(&ip).is_ok());
    }

    #[test]
    fn rate_limiter_caps_tracked_addresses() {
        let mut limiter = RateLimiter::default();
        for index in 0..=10_000 {
            let ip = IpAddr::V4(std::net::Ipv4Addr::from(index));
            limiter.record_failure(ip);
        }

        assert!(limiter.entries.len() <= 10_000);
    }

    #[tokio::test]
    async fn login_recovers_from_poisoned_rate_limiter() {
        let auth = AuthState::new(Some("synthetic-token".into()));
        let poisoned = auth.rate_limiter.clone();
        std::thread::spawn(move || {
            let _guard = poisoned.lock().unwrap();
            panic!("synthetic poison");
        })
        .join()
        .expect_err("thread should panic");
        let state = crate::bootstrap::BootstrapState::new(dupesift_daemon::ShutdownToken::new())
            .with_auth(auth);

        let response = handle_login(
            State(state),
            ConnectInfo("198.51.100.1:1234".parse().unwrap()),
            HeaderMap::new(),
            Uri::from_static("/api/login"),
            Json(LoginPayload {
                token: "wrong-token".into(),
            }),
        )
        .await;

        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn test_extract_client_ip_loopback_vs_peer() {
        let loopback_ipv4: IpAddr = "127.0.0.1".parse().unwrap();
        let loopback_ipv6: IpAddr = "::1".parse().unwrap();
        let external_ip: IpAddr = "198.51.100.25".parse().unwrap();

        // 1. Loopback peer with X-Forwarded-For: trusts the proxy-appended (last) entry
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", "203.0.113.10, 10.0.0.1".parse().unwrap());
        assert_eq!(
            extract_client_ip(loopback_ipv4, &headers),
            "10.0.0.1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(
            extract_client_ip(loopback_ipv6, &headers),
            "10.0.0.1".parse::<IpAddr>().unwrap()
        );

        // 2. Loopback peer with X-Real-IP: trusts X-Real-IP
        let mut headers_real = HeaderMap::new();
        headers_real.insert("x-real-ip", "203.0.113.55".parse().unwrap());
        assert_eq!(
            extract_client_ip(loopback_ipv4, &headers_real),
            "203.0.113.55".parse::<IpAddr>().unwrap()
        );

        // 3. Loopback peer with no headers: returns loopback
        let empty_headers = HeaderMap::new();
        assert_eq!(
            extract_client_ip(loopback_ipv4, &empty_headers),
            loopback_ipv4
        );

        // 4. Non-loopback peer with spoofed XFF or X-Real-IP: IGNORES headers, returns TCP peer IP!
        assert_eq!(extract_client_ip(external_ip, &headers), external_ip);
        assert_eq!(extract_client_ip(external_ip, &headers_real), external_ip);
        assert_eq!(extract_client_ip(external_ip, &empty_headers), external_ip);
    }

    #[test]
    fn test_auth_state_token_trimming_and_empty() {
        let auth_spaces = AuthState::new(Some("   secret-trimmed \t\r\n ".to_string()));
        assert_eq!(auth_spaces.api_token(), Some("secret-trimmed"));

        let auth_empty = AuthState::new(Some("   \t\n ".to_string()));
        assert_eq!(auth_empty.api_token(), None);

        let auth_none = AuthState::new(None);
        assert_eq!(auth_none.api_token(), None);
    }

    #[tokio::test]
    async fn test_auth_check_matrix() {
        let auth = AuthState::new(Some("my-secret-token".to_string()));

        // 1. Bearer success
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer my-secret-token"),
        );
        assert_eq!(
            auth.check(&headers, &Method::POST).await,
            Ok(AuthKind::Bearer)
        );

        // 2. Bearer failure
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer wrong-token"),
        );
        assert_eq!(
            auth.check(&headers, &Method::POST).await,
            Err(AuthError::Unauthorized)
        );

        // 3. Cookie session on GET (read-only) without CSRF header: allowed
        let session_id = auth.create_session().await;
        let mut headers = HeaderMap::new();
        headers.insert(
            header::COOKIE,
            HeaderValue::from_str(&format!("dupesift_session={session_id}")).unwrap(),
        );
        assert_eq!(
            auth.check(&headers, &Method::GET).await,
            Ok(AuthKind::Session)
        );

        // 4. Cookie session on POST without CSRF header: rejected with CsrfForbidden
        assert_eq!(
            auth.check(&headers, &Method::POST).await,
            Err(AuthError::CsrfForbidden)
        );

        // 5. Cookie session on POST with CSRF header: allowed
        headers.insert("x-dupesift-request", HeaderValue::from_static("1"));
        assert_eq!(
            auth.check(&headers, &Method::POST).await,
            Ok(AuthKind::Session)
        );

        // 6. Revoked session fails
        auth.revoke_session(&session_id).await;
        assert_eq!(
            auth.check(&headers, &Method::POST).await,
            Err(AuthError::Unauthorized)
        );
    }
}
