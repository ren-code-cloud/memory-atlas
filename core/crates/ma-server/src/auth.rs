//! HTTP authentication surface for the standalone Rust runtime.
//!
//! This module is independent of PostgreSQL and AI services. It exposes the
//! approved human authentication endpoints over the trusted async
//! `ma_identity::PasswordAuthority`, with protected browser cookies, exact
//! clearing, `no-store` responses, Origin and CSRF enforcement, explicit
//! trusted proxies, generic errors, `Retry-After` and bounded request bodies.
//!
//! It does not issue integration credentials, reset passwords or manage
//! organizations. The legacy shared `API_TOKEN` is never consulted.

#![allow(clippy::result_large_err)] // Responses are the error type at this axum boundary.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use ma_identity::{DeploymentRoot, IdentityError, PasswordAuthority};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

/// Session cookie over HTTPS.
pub const SECURE_SESSION_COOKIE: &str = "__Host-ma_session";
/// Session cookie for the explicit loopback HTTP exception.
pub const LOOPBACK_SESSION_COOKIE: &str = "ma_local_session";
/// CSRF double-submit cookie.
pub const CSRF_COOKIE: &str = "ma_csrf";
/// CSRF request header.
pub const CSRF_HEADER: &str = "x-csrf-token";
/// Default maximum request body in bytes.
pub const DEFAULT_MAX_BODY_BYTES: usize = 16 * 1024;

/// Cookie transport mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieMode {
    /// HTTPS deployment. Secure cookie, `__Host-` prefix.
    Secure,
    /// Explicit local loopback HTTP exception. Never for LAN interfaces.
    LoopbackHttp,
}

impl CookieMode {
    fn session_cookie_name(self) -> &'static str {
        match self {
            Self::Secure => SECURE_SESSION_COOKIE,
            Self::LoopbackHttp => LOOPBACK_SESSION_COOKIE,
        }
    }

    fn secure_attribute(self) -> &'static str {
        match self {
            Self::Secure => "; Secure",
            Self::LoopbackHttp => "",
        }
    }
}

/// Authentication transport configuration.
#[derive(Debug, Clone)]
pub struct AuthConfig {
    cookie_mode: CookieMode,
    allowed_origins: Vec<String>,
    trusted_proxies: Vec<IpAddr>,
    max_body_bytes: usize,
    audience: String,
}

impl AuthConfig {
    /// Builds a validated configuration.
    ///
    /// At least one exact origin is required, the audience must be a bounded
    /// ASCII value, and the body limit is bounded.
    pub fn new(
        cookie_mode: CookieMode,
        allowed_origins: Vec<String>,
        trusted_proxies: Vec<IpAddr>,
        max_body_bytes: usize,
        audience: impl Into<String>,
    ) -> Result<Self, AuthConfigError> {
        let audience = audience.into();
        if allowed_origins.is_empty()
            || allowed_origins
                .iter()
                .any(|origin| origin.is_empty() || origin.len() > 256 || !origin.is_ascii())
        {
            return Err(AuthConfigError::InvalidOrigins);
        }
        if audience.is_empty() || audience.len() > 128 || !audience.is_ascii() {
            return Err(AuthConfigError::InvalidAudience);
        }
        if max_body_bytes == 0 || max_body_bytes > 1024 * 1024 {
            return Err(AuthConfigError::InvalidBodyLimit);
        }
        if cookie_mode == CookieMode::LoopbackHttp {
            for origin in &allowed_origins {
                let parsed = Url::parse(origin).map_err(|_| AuthConfigError::InvalidOrigins)?;
                let host = parsed.host_str().ok_or(AuthConfigError::InvalidOrigins)?;
                let loopback = host.eq_ignore_ascii_case("localhost")
                    || host
                        .parse::<IpAddr>()
                        .map(|address| address.is_loopback())
                        .unwrap_or(false);
                if !loopback {
                    return Err(AuthConfigError::InsecureLoopbackOrigin);
                }
            }
        }
        Ok(Self {
            cookie_mode,
            allowed_origins,
            trusted_proxies,
            max_body_bytes,
            audience,
        })
    }

    pub fn cookie_mode(&self) -> CookieMode {
        self.cookie_mode
    }

    pub fn audience(&self) -> &str {
        &self.audience
    }

    pub fn max_body_bytes(&self) -> usize {
        self.max_body_bytes
    }

    pub fn allowed_origins(&self) -> &[String] {
        &self.allowed_origins
    }
}

/// Configuration failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthConfigError {
    InvalidOrigins,
    /// Loopback HTTP mode was requested with a non-loopback origin.
    InsecureLoopbackOrigin,
    InvalidAudience,
    InvalidBodyLimit,
}

impl std::fmt::Display for AuthConfigError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidOrigins => {
                formatter.write_str("at least one bounded ASCII origin is required")
            }
            Self::InsecureLoopbackOrigin => {
                formatter.write_str("loopback HTTP mode requires loopback origins")
            }
            Self::InvalidAudience => formatter.write_str("audience must be bounded ASCII"),
            Self::InvalidBodyLimit => formatter.write_str("body limit is out of bounds"),
        }
    }
}

impl std::error::Error for AuthConfigError {}

/// Shared authentication state.
#[derive(Clone)]
pub struct AuthState {
    authority: Arc<PasswordAuthority>,
    config: Arc<AuthConfig>,
}

impl AuthState {
    pub fn new(authority: Arc<PasswordAuthority>, config: AuthConfig) -> Self {
        Self {
            authority,
            config: Arc::new(config),
        }
    }

    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// The one identity authority this state shares with the repository
    /// service (MA-MCP-READY R1). The in-process MCP endpoint verifies
    /// bearer tokens against this same authority, so no second accounts
    /// writer lock is ever taken.
    pub(crate) fn authority(&self) -> &Arc<PasswordAuthority> {
        &self.authority
    }
}

/// Initializes the first local account for a deployment.
///
/// This is the protected local path. It never runs inside an HTTP handler and
/// refuses a deployment root that is not safe for initialization.
#[allow(clippy::too_many_arguments)]
pub fn initialize_local_deployment(
    deployment: &DeploymentRoot,
    full_name: &str,
    email: &str,
    password: &str,
    display_name: Option<String>,
) -> Result<String, IdentityError> {
    let authority = PasswordAuthority::initialize(deployment)?;
    let outcome = authority.bootstrap_first_account(&ma_identity::BootstrapRequest::new(
        full_name,
        email,
        password,
        display_name,
    ))?;
    Ok(outcome.user_id().to_owned())
}

/// Builds the authentication router.
pub fn router(state: AuthState) -> Router {
    let body_limit = state.config.max_body_bytes();
    Router::new()
        .route("/api/auth/login", post(login))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/me", get(me))
        .route("/api/auth/refresh", post(refresh))
        .route("/api/auth/sessions", get(list_sessions))
        .route("/api/auth/sessions/{id}", delete(revoke_session))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            transport_guard,
        ))
        .layer(DefaultBodyLimit::max(body_limit))
        .with_state(state)
}

#[derive(Debug, Deserialize)]
struct LoginRequest {
    email: String,
    password: String,
}

#[derive(Debug, Serialize)]
struct LoginResponse {
    session_id: String,
    expires_at: String,
    idle_expires_at: String,
    principal_id: String,
    audience: String,
}

#[derive(Debug, Serialize)]
struct MeResponse {
    session_id: String,
    principal_id: String,
    audience: String,
    request_id: String,
}

#[derive(Debug, Serialize)]
struct SessionEntry {
    session_id: String,
    created_at: String,
    expires_at: String,
    idle_expires_at: String,
    last_used_at: String,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    error: &'static str,
}

async fn login(
    State(state): State<AuthState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Response {
    let Some(client) = resolve_client_address(&state.config, Some(peer), &headers) else {
        return error_response(StatusCode::BAD_REQUEST, "invalid_request");
    };
    let client_text = client.to_string();
    if body.email.len() > 254 || body.password.len() > 512 || body.password.is_empty() {
        return error_response(StatusCode::BAD_REQUEST, "invalid_request");
    }
    match state
        .authority
        .login_async(
            &body.email,
            &body.password,
            Some(client_text.as_str()),
            state.config.audience(),
        )
        .await
    {
        Ok(issued) => {
            let csrf = csrf_token(issued.secret().expose_secret());
            let mut response = Json(LoginResponse {
                session_id: issued.session_id().to_owned(),
                expires_at: issued.expires_at().to_owned(),
                idle_expires_at: issued.idle_expires_at().to_owned(),
                principal_id: issued
                    .context()
                    .principal()
                    .principal_id()
                    .as_str()
                    .to_owned(),
                audience: issued.context().audience().to_owned(),
            })
            .into_response();
            let cookie_mode = state.config.cookie_mode();
            append_cookie(
                &mut response,
                session_cookie(cookie_mode, issued.secret().expose_secret()),
            );
            append_cookie(&mut response, csrf_cookie(cookie_mode, &csrf));
            with_no_store(response)
        }
        Err(error) => map_identity_error(error),
    }
}

async fn logout(State(state): State<AuthState>, headers: HeaderMap) -> Response {
    let Some(secret) = presented_session_cookie(&state.config, &headers) else {
        return error_response(StatusCode::UNAUTHORIZED, "authentication_failed");
    };
    match state.authority.logout_async(&secret).await {
        Ok(()) => {
            let mut response = StatusCode::NO_CONTENT.into_response();
            append_cookie(
                &mut response,
                clear_session_cookie(state.config.cookie_mode()),
            );
            append_cookie(&mut response, clear_csrf_cookie(state.config.cookie_mode()));
            with_no_store(response)
        }
        Err(error) => map_identity_error(error),
    }
}

async fn me(State(state): State<AuthState>, headers: HeaderMap) -> Response {
    let Some(secret) = presented_session_cookie(&state.config, &headers) else {
        return error_response(StatusCode::UNAUTHORIZED, "authentication_failed");
    };
    match state
        .authority
        .resolve_session_async(&secret, state.config.audience())
        .await
    {
        Ok(session) => with_no_store(
            Json(MeResponse {
                session_id: session.session_id().to_owned(),
                principal_id: session
                    .context()
                    .principal()
                    .principal_id()
                    .as_str()
                    .to_owned(),
                audience: session.context().audience().to_owned(),
                request_id: session.context().request_id().to_owned(),
            })
            .into_response(),
        ),
        Err(error) => map_identity_error(error),
    }
}

async fn refresh(State(state): State<AuthState>, headers: HeaderMap) -> Response {
    let Some(secret) = presented_session_cookie(&state.config, &headers) else {
        return error_response(StatusCode::UNAUTHORIZED, "authentication_failed");
    };
    match state
        .authority
        .refresh_session_async(&secret, state.config.audience())
        .await
    {
        Ok(issued) => {
            let csrf = csrf_token(issued.secret().expose_secret());
            let mut response = Json(LoginResponse {
                session_id: issued.session_id().to_owned(),
                expires_at: issued.expires_at().to_owned(),
                idle_expires_at: issued.idle_expires_at().to_owned(),
                principal_id: issued
                    .context()
                    .principal()
                    .principal_id()
                    .as_str()
                    .to_owned(),
                audience: issued.context().audience().to_owned(),
            })
            .into_response();
            let cookie_mode = state.config.cookie_mode();
            append_cookie(
                &mut response,
                session_cookie(cookie_mode, issued.secret().expose_secret()),
            );
            append_cookie(&mut response, csrf_cookie(cookie_mode, &csrf));
            with_no_store(response)
        }
        Err(error) => map_identity_error(error),
    }
}

async fn list_sessions(State(state): State<AuthState>, headers: HeaderMap) -> Response {
    let Some(secret) = presented_session_cookie(&state.config, &headers) else {
        return error_response(StatusCode::UNAUTHORIZED, "authentication_failed");
    };
    match state.authority.list_sessions_async(&secret).await {
        Ok(sessions) => with_no_store(
            Json(
                sessions
                    .into_iter()
                    .map(|session| SessionEntry {
                        session_id: session.session_id,
                        created_at: session.created_at,
                        expires_at: session.expires_at,
                        idle_expires_at: session.idle_expires_at,
                        last_used_at: session.last_used_at,
                    })
                    .collect::<Vec<_>>(),
            )
            .into_response(),
        ),
        Err(error) => map_identity_error(error),
    }
}

async fn revoke_session(
    State(state): State<AuthState>,
    headers: HeaderMap,
    Path(target): Path<String>,
) -> Response {
    let Some(secret) = presented_session_cookie(&state.config, &headers) else {
        return error_response(StatusCode::UNAUTHORIZED, "authentication_failed");
    };
    if target.is_empty()
        || target.len() > 128
        || !target.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return error_response(StatusCode::BAD_REQUEST, "invalid_request");
    }
    match state.authority.revoke_session_async(&secret, &target).await {
        Ok(()) => with_no_store(StatusCode::NO_CONTENT.into_response()),
        Err(error) => map_identity_error(error),
    }
}

/// Enforces Origin and CSRF rules and adds response security headers.
///
/// Shared with sibling transport modules in this crate so the standalone
/// personal API reuses exactly the accepted authentication protections.
pub(crate) async fn transport_guard(
    State(state): State<AuthState>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    if method != Method::GET && method != Method::HEAD {
        if let Err(response) = enforce_origin(&state.config, &headers) {
            return response;
        }
        if path != "/api/auth/login" {
            let session = presented_session_cookie(&state.config, &headers);
            if let Err(response) = enforce_csrf(&headers, session.as_deref()) {
                return response;
            }
        }
    }
    with_no_store(next.run(request).await)
}

fn enforce_origin(config: &AuthConfig, headers: &HeaderMap) -> Result<(), Response> {
    let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
    else {
        return Err(error_response(StatusCode::FORBIDDEN, "origin_rejected"));
    };
    if !config
        .allowed_origins
        .iter()
        .any(|allowed| allowed == origin)
    {
        return Err(error_response(StatusCode::FORBIDDEN, "origin_rejected"));
    }
    Ok(())
}

fn enforce_csrf(headers: &HeaderMap, session: Option<&str>) -> Result<(), Response> {
    let Some(session) = session else {
        return Err(error_response(
            StatusCode::UNAUTHORIZED,
            "authentication_failed",
        ));
    };
    // The proof must match the current session, so a stale proof from a
    // rotated session is rejected even when cookie and header agree.
    let expected = csrf_token(session);
    let cookie = cookie_value(headers, CSRF_COOKIE);
    let header_value = headers
        .get(CSRF_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    match (cookie, header_value) {
        (Some(cookie), Some(header_value))
            if !cookie.is_empty() && cookie == expected && header_value == expected =>
        {
            Ok(())
        }
        _ => Err(error_response(StatusCode::FORBIDDEN, "csrf_rejected")),
    }
}

fn csrf_token(session_secret: &str) -> String {
    let digest = Sha256::digest(format!("csrf:{session_secret}").as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn presented_session_cookie(config: &AuthConfig, headers: &HeaderMap) -> Option<String> {
    cookie_value(headers, config.cookie_mode.session_cookie_name())
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    let mut matches = cookies.split(';').filter_map(|pair| {
        let (key, value) = pair.trim().split_once('=')?;
        (key == name).then(|| value.to_owned())
    });
    let first = matches.next()?;
    // Ambiguous duplicates fail closed.
    if matches.next().is_some() {
        return None;
    }
    Some(first)
}

fn session_cookie(mode: CookieMode, secret: &str) -> String {
    format!(
        "{}={secret}; Path=/; HttpOnly; SameSite=Lax{}",
        mode.session_cookie_name(),
        mode.secure_attribute()
    )
}

fn clear_session_cookie(mode: CookieMode) -> String {
    format!(
        "{}=; Path=/; HttpOnly; SameSite=Lax{}; Max-Age=0",
        mode.session_cookie_name(),
        mode.secure_attribute()
    )
}

fn csrf_cookie(mode: CookieMode, value: &str) -> String {
    format!(
        "{CSRF_COOKIE}={value}; Path=/; SameSite=Lax{}",
        mode.secure_attribute()
    )
}

fn clear_csrf_cookie(mode: CookieMode) -> String {
    format!(
        "{CSRF_COOKIE}=; Path=/; SameSite=Lax{}; Max-Age=0",
        mode.secure_attribute()
    )
}

fn append_cookie(response: &mut Response, cookie: String) {
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
}

fn with_no_store(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers
        .entry(header::VARY)
        .or_insert_with(|| HeaderValue::from_static("Cookie, Origin"));
    response
}

fn error_response(status: StatusCode, error: &'static str) -> Response {
    let mut response = (status, Json(ErrorBody { error })).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    response
}

fn map_identity_error(error: IdentityError) -> Response {
    match error {
        IdentityError::InvalidCredentials => {
            error_response(StatusCode::UNAUTHORIZED, "authentication_failed")
        }
        IdentityError::AuthenticationRateLimited {
            retry_after_seconds,
        } => {
            let mut response = error_response(StatusCode::TOO_MANY_REQUESTS, "rate_limited");
            if let Ok(value) = HeaderValue::from_str(&retry_after_seconds.to_string()) {
                response.headers_mut().insert(header::RETRY_AFTER, value);
            }
            response
        }
        IdentityError::WorkerCapacityUnavailable => {
            let mut response =
                error_response(StatusCode::SERVICE_UNAVAILABLE, "temporarily_unavailable");
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
            response
        }
        IdentityError::InvalidAudience | IdentityError::InvalidClientAddress => {
            error_response(StatusCode::BAD_REQUEST, "invalid_request")
        }
        _ => error_response(StatusCode::INTERNAL_SERVER_ERROR, "authentication_failed"),
    }
}

/// Resolves the client address from the peer and trusted proxy configuration.
///
/// Forwarded values are used only when the peer itself is trusted. Otherwise
/// the peer address is authoritative.
pub fn resolve_client_address(
    config: &AuthConfig,
    peer: Option<SocketAddr>,
    headers: &HeaderMap,
) -> Option<IpAddr> {
    let peer = peer?;
    if !config.trusted_proxies.contains(&peer.ip()) {
        return Some(peer.ip());
    }
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())?;
    let last = forwarded
        .split(',')
        .map(str::trim)
        .rfind(|value| !value.is_empty())?;
    last.parse::<IpAddr>().ok()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use axum::body::to_bytes;
    use axum::body::Body;
    use axum::http::{Method, Request};
    use tower::ServiceExt;

    use super::*;

    const PASS: &str = "correct horse battery staple";
    const ORIGIN: &str = "http://127.0.0.1:9013";

    struct TestRoot {
        path: PathBuf,
    }

    impl TestRoot {
        fn create(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let base = std::env::temp_dir().join("ma-imp-03c-2-http");
            std::fs::create_dir_all(&base).expect("fixture base");
            for _ in 0..64 {
                let nanos = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|duration| duration.as_nanos())
                    .unwrap_or(0);
                let count = COUNTER.fetch_add(1, Ordering::Relaxed);
                let candidate = base.join(format!(
                    "{label}-{}-{nanos:x}-{count:x}",
                    std::process::id()
                ));
                match std::fs::create_dir(&candidate) {
                    Ok(()) => return Self { path: candidate },
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("create fixture directory: {error}"),
                }
            }
            panic!("could not create a unique fixture directory");
        }

        fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    struct Fixture {
        app: Router,
        _root: TestRoot,
    }

    impl Fixture {
        fn new(tag: &str) -> Self {
            let root = TestRoot::create(tag);
            let deployment = DeploymentRoot::for_test_with_audience(root.path(), "memory-atlas");
            initialize_local_deployment(
                &deployment,
                "Ada Lovelace",
                "ada@example.test",
                PASS,
                None,
            )
            .expect("initialize");
            let authority = Arc::new(PasswordAuthority::open(&deployment).expect("open authority"));
            let config = AuthConfig::new(
                CookieMode::LoopbackHttp,
                vec![ORIGIN.to_owned()],
                Vec::new(),
                4096,
                "memory-atlas",
            )
            .expect("config");
            let app = router(AuthState::new(authority, config));
            Self { app, _root: root }
        }

        /// Asserts that `failures` armed exactly the first one-second delay,
        /// then holds it open. Durable timestamps are whole seconds, so that
        /// delay can end as soon as the clock reaches the next second.
        fn hold_first_delay(&self, bucket: &str, failures: i64) {
            let connection = rusqlite::Connection::open(self._root.path().join("accounts.sqlite3"))
                .expect("raw fixture connection");
            let (count, settled_at, blocked_until): (i64, String, Option<String>) = connection
                .query_row(
                    "SELECT attempt_count, updated_at, blocked_until FROM auth_rate_limits \
                     WHERE bucket = ?1",
                    [bucket],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .expect("one counter for the bucket");
            assert_eq!(count, failures);
            assert_eq!(
                blocked_until,
                Some(ma_accounts::add_seconds(&settled_at, 1).expect("one second later"))
            );
            let held = ma_accounts::add_seconds(&settled_at, 600).expect("held delay");
            let updated = connection
                .execute(
                    "UPDATE auth_rate_limits SET blocked_until = ?1 WHERE bucket = ?2",
                    [held.as_str(), bucket],
                )
                .expect("hold the delay");
            assert_eq!(updated, 1);
        }
    }

    fn request(
        method: Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: Option<&str>,
    ) -> Request<Body> {
        let has_origin = headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("origin"));
        let mut builder = Request::builder().method(method).uri(uri);
        if !has_origin {
            builder = builder.header(header::ORIGIN, ORIGIN);
        }
        for (name, value) in headers {
            builder = builder.header(*name, *value);
        }
        let body = body
            .map(|text| Body::from(text.to_owned()))
            .unwrap_or_else(Body::empty);
        let mut request = builder.body(body).expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4321))));
        request
    }

    async fn send(app: &Router, request: Request<Body>) -> Response {
        app.clone().oneshot(request).await.expect("response")
    }

    async fn body_text(response: Response) -> String {
        let bytes = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn set_cookies(response: &Response) -> Vec<String> {
        response
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok().map(str::to_owned))
            .collect()
    }

    fn cookie_pair(cookies: &[String], name: &str) -> Option<String> {
        cookies.iter().find_map(|cookie| {
            let first = cookie.split(';').next()?;
            let (key, value) = first.split_once('=')?;
            (key == name && !value.is_empty()).then(|| format!("{key}={value}"))
        })
    }

    async fn login(app: &Router) -> (Response, Vec<String>) {
        let response = send(
            app,
            request(
                Method::POST,
                "/api/auth/login",
                &[("content-type", "application/json")],
                Some(&format!(
                    "{{\"email\":\"ada@example.test\",\"password\":\"{PASS}\"}}"
                )),
            ),
        )
        .await;
        let cookies = set_cookies(&response);
        (response, cookies)
    }

    #[tokio::test]
    async fn login_sets_protected_cookies_and_no_store() {
        let fixture = Fixture::new("login");
        let (response, cookies) = login(&fixture.app).await;
        assert_eq!(response.status(), StatusCode::OK);
        let session = cookie_pair(&cookies, LOOPBACK_SESSION_COOKIE).expect("session cookie");
        let csrf = cookie_pair(&cookies, CSRF_COOKIE).expect("csrf cookie");
        assert!(session.starts_with(LOOPBACK_SESSION_COOKIE));
        assert!(csrf.starts_with(CSRF_COOKIE));
        let session_header = cookies
            .iter()
            .find(|cookie| cookie.starts_with(LOOPBACK_SESSION_COOKIE))
            .expect("session header");
        assert!(session_header.contains("HttpOnly"));
        assert!(session_header.contains("SameSite=Lax"));
        assert!(session_header.contains("Path=/"));
        assert!(!session_header.contains("Domain"));
        assert!(
            !session_header.contains("Secure"),
            "loopback exception only"
        );
        assert_eq!(
            response
                .headers()
                .get(header::CACHE_CONTROL)
                .and_then(|value| value.to_str().ok()),
            Some("no-store, private")
        );
        let text = body_text(response).await;
        assert!(text.contains("session_id"));
        assert!(!text.contains(PASS));
    }

    #[tokio::test]
    async fn wrong_and_unknown_credentials_are_generic() {
        let fixture = Fixture::new("generic");
        for body in [
            format!("{{\"email\":\"ada@example.test\",\"password\":\"{OTHER}\"}}"),
            "{\"email\":\"unknown@example.test\",\"password\":\"whatever value here\"}".to_owned(),
        ] {
            let response = send(
                &fixture.app,
                request(
                    Method::POST,
                    "/api/auth/login",
                    &[("content-type", "application/json")],
                    Some(&body),
                ),
            )
            .await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
            let text = body_text(response).await;
            assert!(text.contains("authentication_failed"));
        }
    }

    const OTHER: &str = "another entirely different phrase";

    #[tokio::test]
    async fn origin_is_required_for_state_changing_requests() {
        let fixture = Fixture::new("origin");
        let no_origin = request(
            Method::POST,
            "/api/auth/login",
            &[("content-type", "application/json")],
            Some(&format!(
                "{{\"email\":\"ada@example.test\",\"password\":\"{PASS}\"}}"
            )),
        );
        // Remove the default origin header.
        let mut parts = no_origin.into_parts();
        parts.0.headers.remove(header::ORIGIN);
        let stripped = Request::from_parts(parts.0, parts.1);
        let response = send(&fixture.app, stripped).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/login",
                &[
                    ("content-type", "application/json"),
                    ("origin", "http://evil.example"),
                ],
                Some(&format!(
                    "{{\"email\":\"ada@example.test\",\"password\":\"{PASS}\"}}"
                )),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn me_resolves_the_session_and_requires_a_cookie() {
        let fixture = Fixture::new("me");
        let (_, cookies) = login(&fixture.app).await;
        let session = cookie_pair(&cookies, LOOPBACK_SESSION_COOKIE).expect("session");
        let response = send(
            &fixture.app,
            request(Method::GET, "/api/auth/me", &[("cookie", &session)], None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let text = body_text(response).await;
        assert!(text.contains("human:"));
        assert!(text.contains("\"audience\":\"memory-atlas\""));

        let response = send(
            &fixture.app,
            request(Method::GET, "/api/auth/me", &[], None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn refresh_rotates_and_the_old_cookie_fails() {
        let fixture = Fixture::new("refresh");
        let (_, cookies) = login(&fixture.app).await;
        let session = cookie_pair(&cookies, LOOPBACK_SESSION_COOKIE).expect("session");
        let csrf = cookie_pair(&cookies, CSRF_COOKIE).expect("csrf");
        let csrf_value = csrf.split_once('=').expect("pair").1;
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/refresh",
                &[
                    ("cookie", &format!("{session}; {csrf}")),
                    (CSRF_HEADER, csrf_value),
                ],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let rotated = set_cookies(&response);
        let new_session = cookie_pair(&rotated, LOOPBACK_SESSION_COOKIE).expect("rotated session");
        assert_ne!(new_session, session);

        let response = send(
            &fixture.app,
            request(Method::GET, "/api/auth/me", &[("cookie", &session)], None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        let response = send(
            &fixture.app,
            request(
                Method::GET,
                "/api/auth/me",
                &[("cookie", &new_session)],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn logout_requires_csrf_and_clears_cookies() {
        let fixture = Fixture::new("logout");
        let (_, cookies) = login(&fixture.app).await;
        let session = cookie_pair(&cookies, LOOPBACK_SESSION_COOKIE).expect("session");
        let csrf = cookie_pair(&cookies, CSRF_COOKIE).expect("csrf");
        let csrf_value = csrf.split_once('=').expect("pair").1;

        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/logout",
                &[("cookie", &format!("{session}; {csrf}"))],
                None,
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "missing CSRF header"
        );

        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/logout",
                &[
                    ("cookie", &format!("{session}; {csrf}")),
                    (CSRF_HEADER, csrf_value),
                ],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let cleared = set_cookies(&response);
        assert!(cleared.iter().any(|cookie| cookie.contains("Max-Age=0")));

        let response = send(
            &fixture.app,
            request(Method::GET, "/api/auth/me", &[("cookie", &session)], None),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn sessions_list_and_owned_revocation() {
        let fixture = Fixture::new("sessions");
        let (_, first_cookies) = login(&fixture.app).await;
        let (_, second_cookies) = login(&fixture.app).await;
        let first = cookie_pair(&first_cookies, LOOPBACK_SESSION_COOKIE).expect("first");
        let second = cookie_pair(&second_cookies, LOOPBACK_SESSION_COOKIE).expect("second");
        let second_csrf = cookie_pair(&second_cookies, CSRF_COOKIE).expect("csrf");
        let second_csrf_value = second_csrf.split_once('=').expect("pair").1;

        let response = send(
            &fixture.app,
            request(
                Method::GET,
                "/api/auth/sessions",
                &[("cookie", &first)],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let text = body_text(response).await;
        assert_eq!(text.matches("session_id").count(), 2);
        assert!(!text.contains("token_hash"));

        let sessions: Vec<&str> = text.split("session_id").collect();
        assert!(sessions.len() >= 2);
        let target = text
            .split("\"session_id\":\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("target session id");
        let response = send(
            &fixture.app,
            request(
                Method::DELETE,
                &format!("/api/auth/sessions/{target}"),
                &[
                    ("cookie", &format!("{second}; {second_csrf}")),
                    (CSRF_HEADER, second_csrf_value),
                ],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn legacy_bearer_token_does_not_authenticate() {
        let fixture = Fixture::new("legacy-token");
        let response = send(
            &fixture.app,
            request(
                Method::GET,
                "/api/auth/me",
                &[("authorization", "Bearer legacy-shared-token")],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn oversized_body_is_rejected() {
        let fixture = Fixture::new("oversized");
        let oversized = "a".repeat(8192);
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/login",
                &[("content-type", "application/json")],
                Some(&format!(
                    "{{\"email\":\"ada@example.test\",\"password\":\"{oversized}\"}}"
                )),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[test]
    fn loopback_mode_rejects_non_loopback_origin() {
        assert_eq!(
            AuthConfig::new(
                CookieMode::LoopbackHttp,
                vec!["https://memory-atlas.example".to_owned()],
                Vec::new(),
                4096,
                "memory-atlas",
            )
            .unwrap_err(),
            AuthConfigError::InsecureLoopbackOrigin
        );
        AuthConfig::new(
            CookieMode::Secure,
            vec!["https://memory-atlas.example".to_owned()],
            Vec::new(),
            4096,
            "memory-atlas",
        )
        .expect("secure mode permits an HTTPS origin");
    }

    #[test]
    fn secure_cookie_attributes_are_exact() {
        let issue = session_cookie(CookieMode::Secure, "secret-value");
        assert!(issue.starts_with("__Host-ma_session="));
        assert!(issue.contains("Secure"));
        assert!(issue.contains("HttpOnly"));
        assert!(issue.contains("SameSite=Lax"));
        assert!(!issue.contains("Domain"));
        let clear = clear_session_cookie(CookieMode::Secure);
        assert!(clear.contains("Max-Age=0"));
        assert!(clear.contains("Secure"));
    }

    #[tokio::test]
    async fn stale_csrf_after_rotation_is_rejected() {
        let fixture = Fixture::new("stale-csrf");
        let (_, cookies) = login(&fixture.app).await;
        let session = cookie_pair(&cookies, LOOPBACK_SESSION_COOKIE).expect("session");
        let csrf = cookie_pair(&cookies, CSRF_COOKIE).expect("csrf");
        let stale = csrf.split_once('=').expect("pair").1.to_owned();
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/refresh",
                &[
                    ("cookie", &format!("{session}; {csrf}")),
                    (CSRF_HEADER, &stale),
                ],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let rotated = set_cookies(&response);
        let new_session = cookie_pair(&rotated, LOOPBACK_SESSION_COOKIE).expect("new session");
        let new_csrf = cookie_pair(&rotated, CSRF_COOKIE).expect("new csrf");
        let current = new_csrf.split_once('=').expect("pair").1;

        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/logout",
                &[
                    ("cookie", &format!("{new_session}; {csrf}")),
                    (CSRF_HEADER, &stale),
                ],
                None,
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::FORBIDDEN,
            "stale proof must not authorize a rotated session"
        );
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/logout",
                &[
                    ("cookie", &format!("{new_session}; {new_csrf}")),
                    (CSRF_HEADER, current),
                ],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn duplicate_session_cookies_fail_closed() {
        let fixture = Fixture::new("duplicate-cookie");
        let (_, cookies) = login(&fixture.app).await;
        let session = cookie_pair(&cookies, LOOPBACK_SESSION_COOKIE).expect("session");
        let response = send(
            &fixture.app,
            request(
                Method::GET,
                "/api/auth/me",
                &[("cookie", &format!("{session}; {session}"))],
                None,
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn rate_limited_login_returns_429_with_retry_after() {
        let fixture = Fixture::new("http-rate-limit");
        for _ in 0..5 {
            let response = send(
                &fixture.app,
                request(
                    Method::POST,
                    "/api/auth/login",
                    &[("content-type", "application/json")],
                    Some(&format!(
                        "{{\"email\":\"ada@example.test\",\"password\":\"{OTHER}\"}}"
                    )),
                ),
            )
            .await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        fixture.hold_first_delay("login_email", 5);
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/login",
                &[("content-type", "application/json")],
                Some(&format!(
                    "{{\"email\":\"ada@example.test\",\"password\":\"{PASS}\"}}"
                )),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(response.headers().get(header::RETRY_AFTER).is_some());
    }

    #[tokio::test]
    async fn ip_threshold_blocks_across_distinct_emails() {
        let fixture = Fixture::new("http-ip-limit");
        for index in 0..50 {
            let email = format!("synthetic-{index}@example.test");
            let response = send(
                &fixture.app,
                request(
                    Method::POST,
                    "/api/auth/login",
                    &[("content-type", "application/json")],
                    Some(&format!(
                        "{{\"email\":\"{email}\",\"password\":\"{OTHER}\"}}"
                    )),
                ),
            )
            .await;
            assert_eq!(
                response.status(),
                StatusCode::UNAUTHORIZED,
                "attempt {index}"
            );
        }
        fixture.hold_first_delay("login_ip", 50);
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/login",
                &[("content-type", "application/json")],
                Some(&format!(
                    "{{\"email\":\"final@example.test\",\"password\":\"{PASS}\"}}"
                )),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(response.headers().get(header::RETRY_AFTER).is_some());
    }

    #[tokio::test]
    async fn email_delay_recovers_after_window_expiry() {
        let fixture = Fixture::new("http-recovery");
        for _ in 0..5 {
            let response = send(
                &fixture.app,
                request(
                    Method::POST,
                    "/api/auth/login",
                    &[("content-type", "application/json")],
                    Some(&format!(
                        "{{\"email\":\"ada@example.test\",\"password\":\"{OTHER}\"}}"
                    )),
                ),
            )
            .await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        fixture.hold_first_delay("login_email", 5);
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/login",
                &[("content-type", "application/json")],
                Some(&format!(
                    "{{\"email\":\"ada@example.test\",\"password\":\"{PASS}\"}}"
                )),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        // Controlled-clock seam: backdate the durable window on the isolated
        // fixture only. Production has no clock injection.
        let connection = rusqlite::Connection::open(fixture._root.path().join("accounts.sqlite3"))
            .expect("raw fixture connection");
        connection
            .execute(
                "UPDATE auth_rate_limits SET window_started_at = '2020-01-01T00:00:00Z', \
                     blocked_until = '2020-01-01T00:00:01Z'",
                [],
            )
            .expect("backdate window");
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/login",
                &[("content-type", "application/json")],
                Some(&format!(
                    "{{\"email\":\"ada@example.test\",\"password\":\"{PASS}\"}}"
                )),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn success_resets_email_history_but_preserves_ip_history() {
        let fixture = Fixture::new("http-settlement");
        for _ in 0..4 {
            let response = send(
                &fixture.app,
                request(
                    Method::POST,
                    "/api/auth/login",
                    &[("content-type", "application/json")],
                    Some(&format!(
                        "{{\"email\":\"ada@example.test\",\"password\":\"{OTHER}\"}}"
                    )),
                ),
            )
            .await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/login",
                &[("content-type", "application/json")],
                Some(&format!(
                    "{{\"email\":\"ada@example.test\",\"password\":\"{PASS}\"}}"
                )),
            ),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        let connection = rusqlite::Connection::open(fixture._root.path().join("accounts.sqlite3"))
            .expect("raw fixture connection");
        let email_rows: i64 = connection
            .query_row(
                "SELECT count(*) FROM auth_rate_limits WHERE bucket = 'login_email'",
                [],
                |row| row.get(0),
            )
            .expect("email counter");
        assert_eq!(email_rows, 0, "proven email history is reset");
        let ip_count: i64 = connection
            .query_row(
                "SELECT attempt_count FROM auth_rate_limits WHERE bucket = 'login_ip'",
                [],
                |row| row.get(0),
            )
            .expect("ip counter");
        assert_eq!(ip_count, 4, "IP failure history is preserved");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_login_admission_respects_confirmed_plus_in_flight() {
        let fixture = Fixture::new("http-concurrent-admission");
        for _ in 0..4 {
            let response = send(
                &fixture.app,
                request(
                    Method::POST,
                    "/api/auth/login",
                    &[("content-type", "application/json")],
                    Some(&format!(
                        "{{\"email\":\"ada@example.test\",\"password\":\"{OTHER}\"}}"
                    )),
                ),
            )
            .await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let attempt = || {
            send(
                &fixture.app,
                request(
                    Method::POST,
                    "/api/auth/login",
                    &[("content-type", "application/json")],
                    Some(&format!(
                        "{{\"email\":\"ada@example.test\",\"password\":\"{OTHER}\"}}"
                    )),
                ),
            )
        };
        let (first, second) = tokio::join!(attempt(), attempt());
        let statuses = [first.status(), second.status()];
        assert_eq!(
            statuses
                .iter()
                .filter(|status| **status == StatusCode::UNAUTHORIZED)
                .count(),
            1,
            "{statuses:?}"
        );
        assert_eq!(
            statuses
                .iter()
                .filter(|status| **status == StatusCode::TOO_MANY_REQUESTS)
                .count(),
            1,
            "one attempt must be denied by the admission invariant: {statuses:?}"
        );
        let connection = rusqlite::Connection::open(fixture._root.path().join("accounts.sqlite3"))
            .expect("raw fixture connection");
        let count: i64 = connection
            .query_row(
                "SELECT attempt_count FROM auth_rate_limits WHERE bucket = 'login_email'",
                [],
                |row| row.get(0),
            )
            .expect("email counter");
        assert_eq!(count, 5, "no lost failure accounting");
    }

    #[tokio::test]
    async fn delay_expiry_is_independent_of_window_expiry() {
        let fixture = Fixture::new("http-delay-expiry");
        for _ in 0..5 {
            let response = send(
                &fixture.app,
                request(
                    Method::POST,
                    "/api/auth/login",
                    &[("content-type", "application/json")],
                    Some(&format!(
                        "{{\"email\":\"ada@example.test\",\"password\":\"{OTHER}\"}}"
                    )),
                ),
            )
            .await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        let connection = rusqlite::Connection::open(fixture._root.path().join("accounts.sqlite3"))
            .expect("raw fixture connection");
        connection
            .execute(
                "UPDATE auth_rate_limits SET blocked_until = window_started_at",
                [],
            )
            .expect("expire only the delay");
        let window_rows: i64 = connection
            .query_row("SELECT count(*) FROM auth_rate_limits", [], |row| {
                row.get(0)
            })
            .expect("window rows");
        assert!(window_rows > 0, "failure history is still in the window");
        let response = send(
            &fixture.app,
            request(
                Method::POST,
                "/api/auth/login",
                &[("content-type", "application/json")],
                Some(&format!(
                    "{{\"email\":\"ada@example.test\",\"password\":\"{PASS}\"}}"
                )),
            ),
        )
        .await;
        assert_eq!(
            response.status(),
            StatusCode::OK,
            "an expired delay admits the next eligible attempt"
        );
    }

    #[test]
    fn trusted_proxy_resolution_is_explicit() {
        let config = AuthConfig::new(
            CookieMode::LoopbackHttp,
            vec![ORIGIN.to_owned()],
            vec!["10.0.0.1".parse().expect("proxy")],
            4096,
            "memory-atlas",
        )
        .expect("config");
        let peer = SocketAddr::from(([10, 0, 0, 1], 443));
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.9"));
        assert_eq!(
            resolve_client_address(&config, Some(peer), &headers),
            Some("203.0.113.9".parse().expect("ip"))
        );
        let untrusted = SocketAddr::from(([198, 51, 100, 7], 443));
        assert_eq!(
            resolve_client_address(&config, Some(untrusted), &headers),
            Some("198.51.100.7".parse().expect("ip"))
        );
        assert!(resolve_client_address(&config, None, &headers).is_none());
    }
}
