//! Server runtime wiring: configuration, PostgreSQL pool construction, and
//! the merged application router for the implemented route families.
//!
//! Route families wired (contracts/core.openapi.yaml):
//!   - external-proposal intake (3 routes, already battery-verified)
//!   - read-only memory retrieval (4 routes, read-parity-verified)
//!
//! Deliberate scope boundaries:
//!   - No canonical-memory write, approval, settlement, or lifecycle path is
//!     wired here; the binary serves read/retrieval plus proposal intake.
//!   - The pool is constructed with bounded, explicit settings mirroring the
//!     incumbent's `pg` pool (max 5 connections, 5s acquire timeout) and the
//!     connection is verified EAGERLY at startup so a wrong DATABASE_URL
//!     fails fast with a clean message. Error text never includes the URL
//!     or any credential.
//!   - One configuration system only: environment + argv, matching the
//!     existing MEMORY_ATLAS_* conventions (no .env parsing here; deployment
//!     composes environment).

use std::sync::Arc;
use std::time::Duration;

use ma_application::port::{
    EmbeddingPort, EmbeddingProviderError, ExternalProposalLedger, MemoryQueryStore,
    ProviderIdentity,
};
use ma_application::query::MemoryQueryService;
use ma_application::retrieval::HybridSearchService;
use ma_application::service::ExternalProposalService;
use ma_persistence::{
    EmbeddingProviderConfig, InMemoryLedger, InMemoryMemoryQueries, MockEmbeddingProvider,
    OpenAiCompatibleEmbeddingConfig, OpenAiCompatibleEmbeddingProvider, PostgresEmbeddingSearch,
    PostgresLedger, PostgresLexicalSearch, PostgresMemoryQueries, SecretApiKey,
};
use url::Url;

use crate::ai_client::{ai_worker_config_from_env, AiWorkerConfig};
use crate::ai_fallback::ai_fallback_router;
use crate::catalog::catalog_router;
use crate::context::context_router;
use crate::decisions::decisions_router;
use crate::health::{health_router, HealthState};
use crate::knowledge::knowledge_router;
use crate::memory_read::{memory_read_router, MemoryReadState};
use crate::search::{search_router, SearchState};
use crate::sessions::sessions_router;
use crate::state::ApiState;
use crate::transport::{external_proposals_router, TransportState};
use crate::{ConfigError, ServerConfig};

/// Runtime configuration: one system (environment + argv), validated before
/// any connection attempt. The database URL is held but never logged,
/// echoed, or embedded in error text.
#[derive(Clone)]
pub struct RuntimeConfig {
    pub bind_address: std::net::SocketAddr,
    pub database_url: String,
    pub api_token: Option<String>,
    pub pool_max_connections: u32,
    pub pool_acquire_timeout: Duration,
    /// Hybrid-search similarity floor (SEARCH_MIN_SIMILARITY; incumbent
    /// default 0.3 with the same invalid-value fallback).
    pub search_min_similarity: f64,
    pub embedding_provider: EmbeddingProviderConfig,
    /// Pending-proposal time-to-live (PROPOSAL_TTL_MS; shared policy with the
    /// Node incumbent, default 7 days). Enforced at settlement: stale pending
    /// rows expire instead of approving on every settlement route.
    pub proposal_ttl_ms: i64,
    /// Python AI worker connection (validated; used for worker health
    /// verification and future advisory-analysis proxying).
    pub ai_worker: AiWorkerConfig,
}

impl std::fmt::Debug for RuntimeConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RuntimeConfig")
            .field("bind_address", &self.bind_address)
            .field("database_url", &"[REDACTED]")
            .field("api_token", &self.api_token.as_ref().map(|_| "[REDACTED]"))
            .field("pool_max_connections", &self.pool_max_connections)
            .field("pool_acquire_timeout", &self.pool_acquire_timeout)
            .field("search_min_similarity", &self.search_min_similarity)
            .field("proposal_ttl_ms", &self.proposal_ttl_ms)
            .field("embedding_provider", &self.embedding_provider)
            .field("ai_worker_base_url", &self.ai_worker.base_url)
            .field("ai_worker_timeout", &self.ai_worker.timeout)
            .field(
                "ai_worker_token",
                &self.ai_worker.has_token.then_some("[REDACTED]"),
            )
            .finish()
    }
}

const DEFAULT_POOL_MAX_CONNECTIONS: u32 = 5;
const DEFAULT_POOL_ACQUIRE_TIMEOUT_MS: u32 = 5_000;
/// Shared pending-proposal review window with the Node incumbent
/// (PROPOSAL_TTL_MS; Node default 7 days). Single policy, two enforcers.
pub const DEFAULT_PROPOSAL_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// Upper bound keeps fat-fingered values (e.g. seconds mistaken for ms is
/// still representable) from silently disabling expiry; 366 days in ms.
const MAX_PROPOSAL_TTL_MS: i64 = 366 * 24 * 60 * 60 * 1000;

impl RuntimeConfig {
    /// Validates and assembles configuration. `database_url_override` exists
    /// for tests (dead-pinned URLs); when `None` the value comes from
    /// `DATABASE_URL`. `bind_override` (argv `--address`) wins over
    /// `MEMORY_ATLAS_SERVER_BIND`, matching the incumbent's documented
    /// argument precedence.
    pub fn from_env_with(
        database_url_override: Option<&str>,
        bind_override: Option<&str>,
    ) -> Result<Self, RuntimeError> {
        let bind = bind_override.map(str::to_owned).or_else(|| {
            std::env::var("MEMORY_ATLAS_SERVER_BIND")
                .ok()
                .filter(|raw| !raw.trim().is_empty())
        });
        let server = ServerConfig::parse(bind.as_deref())?;
        let raw = database_url_override
            .map(str::to_owned)
            .or_else(|| std::env::var("DATABASE_URL").ok())
            .map(|raw| raw.trim().to_owned())
            .filter(|raw| !raw.is_empty())
            .ok_or(RuntimeError::MissingDatabaseUrl)?;
        validate_database_url(&raw)?;
        let api_token = std::env::var("API_TOKEN")
            .ok()
            .map(|token| token.trim().to_owned())
            .filter(|token| !token.is_empty());
        let pool_max_connections = pool_env_u32(
            "MEMORY_ATLAS_POOL_MAX_CONNECTIONS",
            DEFAULT_POOL_MAX_CONNECTIONS,
            1,
            64,
        )?;
        let pool_acquire_timeout = Duration::from_millis(u64::from(pool_env_u32(
            "MEMORY_ATLAS_POOL_ACQUIRE_TIMEOUT_MS",
            DEFAULT_POOL_ACQUIRE_TIMEOUT_MS,
            1,
            600_000,
        )?));
        Ok(Self {
            bind_address: server.bind_address,
            database_url: raw,
            api_token,
            pool_max_connections,
            pool_acquire_timeout,
            proposal_ttl_ms: proposal_ttl_ms_from_env()?,
            search_min_similarity: ma_application::retrieval::min_similarity_from_env(
                std::env::var("SEARCH_MIN_SIMILARITY").ok().as_deref(),
            ),
            embedding_provider: embedding_provider_from_env()?,
            ai_worker: ai_worker_config_from_env()
                .map_err(|_| RuntimeError::InvalidAiWorkerConfig)?,
        })
    }

    pub fn from_env() -> Result<Self, RuntimeError> {
        Self::from_env_with(None, None)
    }

    pub fn embedding_provider_label(&self) -> String {
        match &self.embedding_provider {
            EmbeddingProviderConfig::Mock => "mock".to_owned(),
            EmbeddingProviderConfig::OpenAiCompatible(config) => {
                format!("openai-compatible (model: {})", config.model)
            }
        }
    }
}

/// Mirrors the incumbent's DATABASE_URL validation: must be a valid URL with
/// postgres or postgresql protocol. Hand-checked (no URL dependency); the
/// value itself is never surfaced in errors.
fn validate_database_url(raw: &str) -> Result<(), RuntimeError> {
    let (scheme, rest) = raw
        .split_once("://")
        .ok_or(RuntimeError::InvalidDatabaseUrl)?;
    if scheme != "postgres" && scheme != "postgresql" {
        return Err(RuntimeError::InvalidDatabaseUrl);
    }
    if rest.is_empty() {
        return Err(RuntimeError::InvalidDatabaseUrl);
    }
    Ok(())
}

fn pool_env_u32(name: &str, default: u32, min: u32, max: u32) -> Result<u32, RuntimeError> {
    let raw = match std::env::var(name) {
        Ok(raw) => raw,
        Err(_) => return Ok(default),
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(default);
    }
    raw.parse::<u32>()
        .ok()
        .filter(|value| (min..=max).contains(value))
        .ok_or(RuntimeError::InvalidPoolSetting(name.to_owned()))
}

fn embedding_provider_from_env() -> Result<EmbeddingProviderConfig, RuntimeError> {
    let selected = match std::env::var("EMBEDDING_PROVIDER") {
        Ok(raw) => raw.trim().to_owned(),
        Err(_) => return Err(RuntimeError::MissingEmbeddingProvider),
    };
    if selected.is_empty() {
        return Err(RuntimeError::MissingEmbeddingProvider);
    }
    match selected.as_str() {
        "mock" => Ok(EmbeddingProviderConfig::Mock),
        "openai-compatible" => Ok(EmbeddingProviderConfig::OpenAiCompatible(
            open_ai_compatible_config_from_env()?,
        )),
        other => Err(RuntimeError::UnknownEmbeddingProvider(other.to_owned())),
    }
}

fn open_ai_compatible_config_from_env() -> Result<OpenAiCompatibleEmbeddingConfig, RuntimeError> {
    let base_url = env_string("OPENAI_BASE_URL", "https://api.openai.com/v1")
        .map_err(|_| RuntimeError::InvalidEmbeddingBaseUrl)?;
    let base_url = validate_http_url(&base_url)?;
    let model = env_string("OPENAI_EMBEDDING_MODEL", "nomic-embed-text")
        .map_err(|_| RuntimeError::InvalidEmbeddingModel)?;
    let api_key = std::env::var("OPENAI_API_KEY")
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
        .map(SecretApiKey::new);
    let dimensions = positive_integer_env("EMBEDDING_DIM", 768)
        .map_err(|_| RuntimeError::InvalidEmbeddingDimension)?;
    if dimensions != 768 {
        return Err(RuntimeError::InvalidEmbeddingDimension);
    }
    let timeout_ms = positive_integer_env("LLM_TIMEOUT_MS", 60_000)
        .map_err(|_| RuntimeError::InvalidEmbeddingTimeout)?;
    Ok(OpenAiCompatibleEmbeddingConfig {
        base_url,
        api_key,
        model,
        dimensions: dimensions as usize,
        timeout: Duration::from_millis(timeout_ms),
    })
}

fn env_string(name: &str, default: &str) -> Result<String, ()> {
    match std::env::var(name) {
        Ok(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Err(())
            } else {
                Ok(trimmed.to_owned())
            }
        }
        Err(std::env::VarError::NotPresent) => Ok(default.to_owned()),
        Err(_) => Err(()),
    }
}

fn validate_http_url(raw: &str) -> Result<String, RuntimeError> {
    let parsed = Url::parse(raw).map_err(|_| RuntimeError::InvalidEmbeddingBaseUrl)?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none_or(str::is_empty)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(RuntimeError::InvalidEmbeddingBaseUrl);
    }
    Ok(raw.trim_end_matches('/').to_owned())
}

fn positive_integer_env(name: &str, default: u64) -> Result<u64, ()> {
    let raw = match std::env::var(name) {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => return Ok(default),
        Err(_) => return Err(()),
    };
    if raw.is_empty() {
        return Ok(default);
    }
    let value: f64 = raw.trim().parse().map_err(|_| ())?;
    if !value.is_finite() || value.fract() != 0.0 || !(1.0..=3_600_000.0).contains(&value) {
        return Err(());
    }
    Ok(value as u64)
}

/// Pending-proposal TTL shared with the Node incumbent (PROPOSAL_TTL_MS,
/// default 7 days). Absent/blank means default; anything else must be a
/// positive integer of milliseconds, else boot fails fast like Node.
fn proposal_ttl_ms_from_env() -> Result<i64, RuntimeError> {
    let raw = match std::env::var("PROPOSAL_TTL_MS") {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => return Ok(DEFAULT_PROPOSAL_TTL_MS),
        Err(_) => return Err(RuntimeError::InvalidProposalTtl),
    };
    if raw.trim().is_empty() {
        return Ok(DEFAULT_PROPOSAL_TTL_MS);
    }
    let value: f64 = raw
        .trim()
        .parse()
        .map_err(|_| RuntimeError::InvalidProposalTtl)?;
    if !value.is_finite()
        || value.fract() != 0.0
        || !(1.0..=(MAX_PROPOSAL_TTL_MS as f64)).contains(&value)
    {
        return Err(RuntimeError::InvalidProposalTtl);
    }
    Ok(value as i64)
}

/// Runtime failures beyond configuration parsing; `Display` never includes
/// connection strings or credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    Config(ConfigError),
    MissingDatabaseUrl,
    InvalidDatabaseUrl,
    InvalidPoolSetting(String),
    MissingEmbeddingProvider,
    UnknownEmbeddingProvider(String),
    InvalidEmbeddingBaseUrl,
    InvalidEmbeddingModel,
    InvalidEmbeddingDimension,
    InvalidEmbeddingTimeout,
    InvalidProposalTtl,
    EmbeddingProviderInit,
    InvalidAiWorkerConfig,
    DatabaseUnavailable,
    BindFailed(String),
}

impl std::fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(error) => write!(f, "{error}"),
            Self::MissingDatabaseUrl => write!(
                f,
                "DATABASE_URL is not set. Copy .env.example to .env or export the variable."
            ),
            Self::InvalidDatabaseUrl => write!(
                f,
                "DATABASE_URL must use the postgres or postgresql protocol"
            ),
            Self::InvalidPoolSetting(name) => {
                write!(f, "{name} must be an integer in the supported range")
            }
            Self::MissingEmbeddingProvider => write!(
                f,
                "EMBEDDING_PROVIDER is not set. Set it to \"openai-compatible\" for production or \"mock\" for offline tests."
            ),
            Self::UnknownEmbeddingProvider(value) => write!(
                f,
                "unknown EMBEDDING_PROVIDER {value:?}; expected \"openai-compatible\" or \"mock\""
            ),
            Self::InvalidEmbeddingBaseUrl => write!(
                f,
                "OPENAI_BASE_URL must be a valid HTTP(S) URL without embedded credentials"
            ),
            Self::InvalidEmbeddingModel => {
                write!(f, "OPENAI_EMBEDDING_MODEL must be a non-empty string")
            }
            Self::InvalidEmbeddingDimension => write!(f, "EMBEDDING_DIM must be 768"),
            Self::InvalidEmbeddingTimeout => write!(
                f,
                "LLM_TIMEOUT_MS must be an integer between 1 and 3600000"
            ),
            Self::InvalidProposalTtl => write!(
                f,
                "PROPOSAL_TTL_MS must be a positive integer of milliseconds"
            ),
            Self::EmbeddingProviderInit => {
                write!(f, "failed to initialize the embedding provider")
            }
            Self::InvalidAiWorkerConfig => {
                write!(f, "AI_BASE_URL must be an HTTP(S) URL and AI_TIMEOUT_MS an integer between 1 and 3600000")
            }
            // sqlx connection errors can embed host/port (never passwords for
            // postgres URLs, but never risk it): report without the detail.
            Self::DatabaseUnavailable => {
                write!(f, "database connection failed (check DATABASE_URL)")
            }
            Self::BindFailed(detail) => write!(f, "failed to bind listener: {detail}"),
        }
    }
}

impl From<ConfigError> for RuntimeError {
    fn from(error: ConfigError) -> Self {
        Self::Config(error)
    }
}

/// Merges all canonical route families into one router with the shared
/// optional bearer token, CORS for the React development frontend, and the
/// incumbent's route fallback envelope.
pub fn build_runtime_router<L, Q, X, E, P>(
    ledger: L,
    queries: Q,
    lexical: X,
    embedding_search: E,
    embedding_provider: P,
    search_min_similarity: f64,
    proposal_ttl_ms: i64,
    api_token: Option<String>,
    pool: sqlx::PgPool,
) -> axum::Router
where
    L: ExternalProposalLedger + Send + Sync + 'static,
    Q: MemoryQueryStore + Clone + Send + Sync + 'static,
    X: ma_application::port::MemoryLexicalSearch + Send + Sync + 'static,
    E: ma_application::port::MemoryEmbeddingSearch + Send + Sync + 'static,
    P: ma_application::port::EmbeddingPort + Send + Sync + 'static,
{
    let proposal_service = ExternalProposalService::new(ledger, Box::new(chrono::Utc::now));
    let query_service = MemoryQueryService::new(queries.clone());
    let hybrid_service = HybridSearchService::new(
        queries,
        lexical,
        embedding_search,
        embedding_provider,
        search_min_similarity,
    );
    let api = ApiState::new(pool.clone(), api_token.clone(), proposal_ttl_ms);
    external_proposals_router(Arc::new(TransportState::new(
        proposal_service,
        api_token.clone(),
    )))
    .merge(memory_read_router(Arc::new(MemoryReadState::new(
        query_service,
        api_token.clone(),
    ))))
    .merge(search_router(Arc::new(SearchState::new(
        hybrid_service,
        api_token,
    ))))
    .merge(health_router(Arc::new(HealthState::new(pool))))
    .merge(decisions_router(Arc::new(api.clone())))
    .merge(catalog_router(Arc::new(api.clone())))
    .merge(sessions_router(Arc::new(api.clone())))
    .merge(knowledge_router(Arc::new(api.clone())))
    .merge(context_router(Arc::new(api.clone())))
    .merge(ai_fallback_router(Arc::new(api)))
    .fallback(route_fallback)
    .layer(axum::middleware::from_fn(cors_middleware))
}

/// CORS for the React development frontend (Vite) plus the incumbent's
/// security headers on every response. Loopback-only bind remains the
/// primary boundary; the token gate still owns authorization.
async fn cors_middleware(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::http::{Method, StatusCode};
    if req.method() == Method::OPTIONS {
        let mut response = axum::response::Response::new(axum::body::Body::empty());
        *response.status_mut() = StatusCode::NO_CONTENT;
        return with_cors(response);
    }
    with_cors(next.run(req).await)
}

fn with_cors(mut response: axum::response::Response) -> axum::response::Response {
    let headers = response.headers_mut();
    headers.insert(
        "Access-Control-Allow-Origin",
        axum::http::HeaderValue::from_static("*"),
    );
    headers.insert(
        "Access-Control-Allow-Methods",
        axum::http::HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        "Access-Control-Allow-Headers",
        axum::http::HeaderValue::from_static("authorization, content-type"),
    );
    headers.insert(
        "Access-Control-Max-Age",
        axum::http::HeaderValue::from_static("86400"),
    );
    response
}

/// Incumbent 404 envelope (httpServer.ts error mapping).
async fn route_fallback() -> axum::response::Response {
    crate::transport::error_response(
        axum::http::StatusCode::NOT_FOUND,
        "not_found",
        "Route not found",
    )
}

/// Builds the bounded PostgreSQL pool. `connect_lazy` so construction never
/// touches the network; `serve_runtime` verifies the connection eagerly.
pub fn build_pool(config: &RuntimeConfig) -> Result<sqlx::PgPool, RuntimeError> {
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(config.pool_max_connections)
        .acquire_timeout(config.pool_acquire_timeout)
        .connect_lazy(&config.database_url)
        .map_err(|_| RuntimeError::DatabaseUnavailable)
}

enum RuntimeEmbeddingProvider {
    Mock(MockEmbeddingProvider),
    OpenAiCompatible(OpenAiCompatibleEmbeddingProvider),
}

impl EmbeddingPort for RuntimeEmbeddingProvider {
    fn identity(&self) -> ProviderIdentity {
        match self {
            Self::Mock(provider) => provider.identity(),
            Self::OpenAiCompatible(provider) => provider.identity(),
        }
    }

    async fn embed(&self, inputs: &[String]) -> Result<Vec<Vec<f64>>, EmbeddingProviderError> {
        match self {
            Self::Mock(provider) => provider.embed(inputs).await,
            Self::OpenAiCompatible(provider) => provider.embed(inputs).await,
        }
    }
}

fn runtime_embedding_provider(
    config: &EmbeddingProviderConfig,
) -> Result<RuntimeEmbeddingProvider, RuntimeError> {
    match config {
        EmbeddingProviderConfig::Mock => {
            Ok(RuntimeEmbeddingProvider::Mock(MockEmbeddingProvider::new()))
        }
        EmbeddingProviderConfig::OpenAiCompatible(config) => {
            OpenAiCompatibleEmbeddingProvider::new(config.clone())
                .map(RuntimeEmbeddingProvider::OpenAiCompatible)
                .map_err(|_| RuntimeError::EmbeddingProviderInit)
        }
    }
}

/// Full wiring from a validated configuration to a serving process: builds
/// the pool, verifies connectivity eagerly (clean fail-fast), binds the
/// loopback listener, and serves the canonical router until shutdown
/// (Ctrl-C / SIGTERM). Canonical writes and approval settlement run inside
/// this router; see decisions.rs for the atomic guarantee.
pub async fn serve_runtime(config: RuntimeConfig) -> Result<(), RuntimeError> {
    let pool = build_pool(&config)?;
    sqlx::raw_sql("SELECT 1")
        .fetch_all(&pool)
        .await
        .map_err(|_| RuntimeError::DatabaseUnavailable)?;

    let embedding_provider = runtime_embedding_provider(&config.embedding_provider)?;
    let provider_label = config.embedding_provider_label();
    let listener = std::net::TcpListener::bind(config.bind_address)
        .map_err(|error| RuntimeError::BindFailed(format!("{}: {error}", config.bind_address)))?;
    let bound = listener
        .local_addr()
        .map_err(|error| RuntimeError::BindFailed(format!("{error}")))?;
    // tokio requires the socket in non-blocking mode before from_std; a
    // blocking socket registers but never signals readiness (requests would
    // complete the TCP handshake and then hang forever).
    listener
        .set_nonblocking(true)
        .map_err(|error| RuntimeError::BindFailed(format!("{error}")))?;
    let tokio_listener = tokio::net::TcpListener::from_std(listener)
        .map_err(|error| RuntimeError::BindFailed(format!("{error}")))?;

    let router = build_runtime_router(
        PostgresLedger::new(pool.clone()),
        PostgresMemoryQueries::new(pool.clone()),
        PostgresLexicalSearch::new(pool.clone()),
        PostgresEmbeddingSearch::new(pool.clone()),
        embedding_provider,
        config.search_min_similarity,
        config.proposal_ttl_ms,
        config.api_token,
        pool,
    );
    println!(
        "ma-server: listening on loopback {bound} (embedding provider: {provider_label}; ai worker: {}); canonical routes incl. approval settlement",
        config.ai_worker.base_url,
    );
    axum::serve(tokio_listener, router)
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|error| RuntimeError::BindFailed(format!("{error}")))
}

/// Clean startup AND shutdown: SIGINT/SIGTERM (or Ctrl-C on all platforms)
/// drains in-flight requests before the process exits.
async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    println!("ma-server: shutdown signal received; draining in-flight requests");
}

/// Wiring used by route-level tests: identical construction with in-memory
/// adapters and a lazy (never-connected) pool, no database, no sockets.
pub fn test_router() -> axum::Router {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_lazy("postgres://probe-offline:probe-offline@127.0.0.1:1/probe_dead_pool")
        .expect("lazy pool construction never touches the network");
    build_runtime_router(
        InMemoryLedger::new(),
        InMemoryMemoryQueries::new(vec![], vec![], vec![]),
        ma_persistence::memory_search::InMemoryLexicalSearch::new(vec![]),
        ma_persistence::memory_search::InMemoryEmbeddingSearch::new(vec![], vec![]),
        MockEmbeddingProvider::new(),
        ma_application::retrieval::DEFAULT_MIN_SIMILARITY,
        DEFAULT_PROPOSAL_TTL_MS,
        None,
        pool,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use std::sync::Mutex;
    use tower::ServiceExt;

    /// Serializes environment mutations across tests in one process.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn with_env(
        vars: &[(&str, Option<&str>)],
        run: impl FnOnce() -> Result<RuntimeConfig, RuntimeError>,
    ) -> Result<RuntimeConfig, RuntimeError> {
        let _guard = ENV_LOCK.lock().expect("env lock");
        let saved: Vec<(String, Option<String>)> = vars
            .iter()
            .map(|(key, _)| {
                let owned = key.to_string();
                (owned.clone(), std::env::var(&owned).ok())
            })
            .collect();
        for (key, value) in vars {
            match value {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
        let outcome = run();
        for ((key, _), (_, restore)) in vars.iter().zip(saved) {
            match restore {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
        outcome
    }

    const DEAD_URL: &str = "postgres://probe-offline:probe-offline@127.0.0.1:1/probe_dead_pool";

    #[test]
    fn parses_database_url_and_pool_bounds() {
        let config = with_env(
            &[
                ("DATABASE_URL", Some(DEAD_URL)),
                ("API_TOKEN", Some("  token-value  ")),
                ("MEMORY_ATLAS_POOL_MAX_CONNECTIONS", Some("3")),
                ("MEMORY_ATLAS_POOL_ACQUIRE_TIMEOUT_MS", Some("2500")),
                ("MEMORY_ATLAS_SERVER_BIND", None),
                ("EMBEDDING_PROVIDER", Some("mock")),
            ],
            RuntimeConfig::from_env,
        )
        .expect("config parses");
        assert_eq!(config.database_url, DEAD_URL);
        assert_eq!(config.api_token.as_deref(), Some("token-value"));
        assert_eq!(config.pool_max_connections, 3);
        assert_eq!(config.pool_acquire_timeout, Duration::from_millis(2500));
        assert!(config.bind_address.ip().is_loopback());
    }

    #[test]
    fn applies_ts_pool_defaults() {
        let config = with_env(
            &[
                ("DATABASE_URL", Some(DEAD_URL)),
                ("API_TOKEN", None),
                ("MEMORY_ATLAS_POOL_MAX_CONNECTIONS", None),
                ("MEMORY_ATLAS_POOL_ACQUIRE_TIMEOUT_MS", None),
                ("EMBEDDING_PROVIDER", Some("mock")),
            ],
            RuntimeConfig::from_env,
        )
        .expect("config parses");
        assert_eq!(config.pool_max_connections, 5);
        assert_eq!(config.pool_acquire_timeout, Duration::from_millis(5_000));
        assert!(config.api_token.is_none());
    }

    #[test]
    fn rejects_missing_and_invalid_database_urls() {
        let missing = with_env(
            &[("DATABASE_URL", None), ("EMBEDDING_PROVIDER", Some("mock"))],
            RuntimeConfig::from_env,
        )
        .expect_err("missing url must fail");
        assert_eq!(missing, RuntimeError::MissingDatabaseUrl);
        for raw in ["mysql://x/y", "postgres:", "not-a-url"] {
            let error = with_env(
                &[
                    ("DATABASE_URL", Some(raw)),
                    ("EMBEDDING_PROVIDER", Some("mock")),
                ],
                RuntimeConfig::from_env,
            )
            .expect_err("invalid url must fail");
            assert_eq!(error, RuntimeError::InvalidDatabaseUrl);
        }
    }

    #[test]
    fn rejects_out_of_range_pool_settings() {
        for raw in ["0", "65", "abc"] {
            let error = with_env(
                &[
                    ("DATABASE_URL", Some(DEAD_URL)),
                    ("MEMORY_ATLAS_POOL_MAX_CONNECTIONS", Some(raw)),
                    ("EMBEDDING_PROVIDER", Some("mock")),
                ],
                RuntimeConfig::from_env,
            )
            .expect_err("out-of-range pool setting must fail");
            assert_eq!(
                error,
                RuntimeError::InvalidPoolSetting("MEMORY_ATLAS_POOL_MAX_CONNECTIONS".to_owned())
            );
        }
    }

    fn openai_config_with(
        overrides: &[(&str, Option<&str>)],
    ) -> Result<RuntimeConfig, RuntimeError> {
        let mut vars = vec![
            ("DATABASE_URL", Some(DEAD_URL)),
            ("EMBEDDING_PROVIDER", Some("openai-compatible")),
            ("OPENAI_BASE_URL", None),
            ("OPENAI_EMBEDDING_MODEL", None),
            ("OPENAI_API_KEY", None),
            ("EMBEDDING_DIM", None),
            ("LLM_TIMEOUT_MS", None),
        ];
        vars.extend_from_slice(overrides);
        with_env(&vars, RuntimeConfig::from_env)
    }

    #[test]
    fn requires_explicit_embedding_provider() {
        let error = with_env(
            &[
                ("DATABASE_URL", Some(DEAD_URL)),
                ("EMBEDDING_PROVIDER", None),
            ],
            RuntimeConfig::from_env,
        )
        .expect_err("missing provider must fail");
        assert_eq!(error, RuntimeError::MissingEmbeddingProvider);
    }

    #[test]
    fn rejects_unknown_embedding_provider() {
        let error = with_env(
            &[
                ("DATABASE_URL", Some(DEAD_URL)),
                ("EMBEDDING_PROVIDER", Some("bogus")),
            ],
            RuntimeConfig::from_env,
        )
        .expect_err("unknown provider must fail");
        assert_eq!(
            error,
            RuntimeError::UnknownEmbeddingProvider("bogus".to_owned())
        );
    }

    #[test]
    fn proposal_ttl_defaults_absent_or_blank() {
        for ttl in [None, Some(""), Some("   ")] {
            let config = with_env(
                &[
                    ("DATABASE_URL", Some(DEAD_URL)),
                    ("EMBEDDING_PROVIDER", Some("mock")),
                    ("PROPOSAL_TTL_MS", ttl),
                ],
                RuntimeConfig::from_env,
            )
            .expect("ttl default parses");
            assert_eq!(config.proposal_ttl_ms, DEFAULT_PROPOSAL_TTL_MS);
        }
    }

    #[test]
    fn proposal_ttl_accepts_positive_integers() {
        let config = with_env(
            &[
                ("DATABASE_URL", Some(DEAD_URL)),
                ("EMBEDDING_PROVIDER", Some("mock")),
                ("PROPOSAL_TTL_MS", Some("60000")),
            ],
            RuntimeConfig::from_env,
        )
        .expect("valid ttl parses");
        assert_eq!(config.proposal_ttl_ms, 60_000);
    }

    #[test]
    fn proposal_ttl_rejects_non_positive_or_malformed() {
        for ttl in ["0", "-5", "abc", "1.5", ""] {
            if ttl.is_empty() {
                continue;
            }
            let error = with_env(
                &[
                    ("DATABASE_URL", Some(DEAD_URL)),
                    ("EMBEDDING_PROVIDER", Some("mock")),
                    ("PROPOSAL_TTL_MS", Some(ttl)),
                ],
                RuntimeConfig::from_env,
            )
            .expect_err("invalid ttl must fail");
            assert_eq!(error, RuntimeError::InvalidProposalTtl);
        }
    }

    #[test]
    fn parses_openai_compatible_defaults() {
        let config = openai_config_with(&[]).expect("openai-compatible config parses");
        let EmbeddingProviderConfig::OpenAiCompatible(provider) = config.embedding_provider else {
            panic!("expected openai-compatible provider");
        };
        assert_eq!(provider.base_url, "https://api.openai.com/v1");
        assert_eq!(provider.model, "nomic-embed-text");
        assert_eq!(provider.dimensions, 768);
        assert_eq!(provider.timeout, Duration::from_millis(60_000));
        assert!(provider.api_key.is_none());
    }

    #[test]
    fn normalizes_openai_base_url_and_reads_api_key() {
        let config = openai_config_with(&[
            ("OPENAI_BASE_URL", Some("http://127.0.0.1:11434/v1/")),
            ("OPENAI_API_KEY", Some("  test-key  ")),
        ])
        .expect("openai-compatible config parses");
        let EmbeddingProviderConfig::OpenAiCompatible(provider) = config.embedding_provider else {
            panic!("expected openai-compatible provider");
        };
        assert_eq!(provider.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(
            provider.api_key.as_ref().map(SecretApiKey::expose),
            Some("test-key")
        );
    }

    #[test]
    fn rejects_invalid_openai_compatible_settings() {
        fn expect_invalid(overrides: &[(&str, Option<&str>)], expected: RuntimeError) {
            let error = openai_config_with(overrides).expect_err("invalid setting must fail");
            assert_eq!(error, expected);
        }

        expect_invalid(
            &[("OPENAI_BASE_URL", Some("ftp://example.com/v1"))],
            RuntimeError::InvalidEmbeddingBaseUrl,
        );
        expect_invalid(
            &[("OPENAI_BASE_URL", Some("http://user:pass@example.com/v1"))],
            RuntimeError::InvalidEmbeddingBaseUrl,
        );
        expect_invalid(
            &[("OPENAI_BASE_URL", Some(""))],
            RuntimeError::InvalidEmbeddingBaseUrl,
        );
        expect_invalid(
            &[("OPENAI_EMBEDDING_MODEL", Some(""))],
            RuntimeError::InvalidEmbeddingModel,
        );
        expect_invalid(
            &[("EMBEDDING_DIM", Some("1536"))],
            RuntimeError::InvalidEmbeddingDimension,
        );
        expect_invalid(
            &[("EMBEDDING_DIM", Some("768.5"))],
            RuntimeError::InvalidEmbeddingDimension,
        );
        expect_invalid(
            &[("EMBEDDING_DIM", Some("abc"))],
            RuntimeError::InvalidEmbeddingDimension,
        );
        expect_invalid(
            &[("LLM_TIMEOUT_MS", Some("0"))],
            RuntimeError::InvalidEmbeddingTimeout,
        );
        expect_invalid(
            &[("LLM_TIMEOUT_MS", Some("abc"))],
            RuntimeError::InvalidEmbeddingTimeout,
        );
        expect_invalid(
            &[("LLM_TIMEOUT_MS", Some("3600001"))],
            RuntimeError::InvalidEmbeddingTimeout,
        );
    }

    #[test]
    fn runtime_config_debug_redacts_secrets() {
        let config = RuntimeConfig {
            bind_address: ServerConfig::parse(None)
                .expect("default bind")
                .bind_address,
            database_url: "postgres://user:database-secret@127.0.0.1:1/db".to_owned(),
            api_token: Some("token-secret".to_owned()),
            pool_max_connections: 5,
            pool_acquire_timeout: Duration::from_millis(5_000),
            search_min_similarity: ma_application::retrieval::DEFAULT_MIN_SIMILARITY,
            proposal_ttl_ms: DEFAULT_PROPOSAL_TTL_MS,
            ai_worker: crate::ai_client::AiWorkerConfig::new(
                "http://127.0.0.1:4320".to_owned(),
                Duration::from_millis(30_000),
                Some("token-secret".to_owned()),
            ),
            embedding_provider: EmbeddingProviderConfig::OpenAiCompatible(
                OpenAiCompatibleEmbeddingConfig {
                    base_url: "https://api.example.com/v1".to_owned(),
                    api_key: Some(SecretApiKey::new("sk-super-secret")),
                    model: "model-x".to_owned(),
                    dimensions: 768,
                    timeout: Duration::from_millis(60_000),
                },
            ),
        };
        let debug = format!("{config:?}");
        assert!(!debug.contains("database-secret"));
        assert!(!debug.contains("token-secret"));
        assert!(!debug.contains("sk-super-secret"));
        assert!(debug.contains("[REDACTED]"));
    }

    #[tokio::test]
    async fn eager_connect_fails_cleanly_against_dead_url() {
        // 127.0.0.1:1 is a deliberately dead endpoint (the same offline guard
        // the TypeScript parity runner uses): connection refused, no container.
        let config = RuntimeConfig {
            bind_address: ServerConfig::parse(None)
                .expect("default bind")
                .bind_address,
            database_url: DEAD_URL.to_owned(),
            api_token: None,
            pool_max_connections: 1,
            pool_acquire_timeout: Duration::from_millis(500),
            search_min_similarity: ma_application::retrieval::DEFAULT_MIN_SIMILARITY,
            proposal_ttl_ms: DEFAULT_PROPOSAL_TTL_MS,
            ai_worker: crate::ai_client::AiWorkerConfig::new(
                "http://127.0.0.1:4320".to_owned(),
                Duration::from_millis(1_000),
                None,
            ),
            embedding_provider: EmbeddingProviderConfig::Mock,
        };
        let error = serve_runtime(config)
            .await
            .expect_err("dead pool must fail cleanly");
        assert_eq!(error, RuntimeError::DatabaseUnavailable);
        // The error text must not leak the URL or credentials.
        assert!(!format!("{error}").contains("probe-offline"));
        assert!(!format!("{error}").contains("DATABASE_URL="));
    }

    #[tokio::test]
    async fn merged_router_serves_all_eight_routes() {
        let router = test_router();
        // External-proposal intake family (in-memory ledger):
        let (status, _) = drive(&router, "POST", "/api/external-session-proposals").await;
        assert_eq!(status, 400, "register validates the body");
        let (status, _) = drive(
            &router,
            "GET",
            "/api/external-session-proposals/ses_demo123",
        )
        .await;
        assert_eq!(status, 200, "pending listing validates the session id");
        let (status, _) = drive(
            &router,
            "POST",
            "/api/external-session-proposals/abc/presented",
        )
        .await;
        assert_eq!(status, 400, "presented validates the candidate id");
        // Read-only memory family (in-memory queries):
        let (status, _) = drive(&router, "GET", "/api/memories").await;
        assert_eq!(status, 200);
        let (status, _) = drive(
            &router,
            "GET",
            "/api/memories/0190c0e0-0000-7000-8000-000000000001",
        )
        .await;
        assert_eq!(status, 404);
        let (status, _) = drive(
            &router,
            "GET",
            "/api/memories/0190c0e0-0000-7000-8000-000000000001/relationships",
        )
        .await;
        assert_eq!(status, 404);
        let (status, _) = drive(&router, "GET", "/api/graph").await;
        assert_eq!(status, 200);
        // Hybrid search family (in-memory adapters + mock provider):
        let (status, _) = drive_with_body(
            &router,
            "POST",
            "/api/memories/search",
            Some(r#"{"query":"migration timing"}"#.to_owned()),
        )
        .await;
        assert_eq!(status, 200, "hybrid search returns the meta envelope");
        let (status, body) = drive_with_body(
            &router,
            "POST",
            "/api/memories/search",
            Some(r#"{"query":"   "}"#.to_owned()),
        )
        .await;
        assert_eq!(status, 400, "blank query rejected");
        assert_eq!(body["error"], "validation_failed");
        // Incumbent fallback envelope for unknown routes:
        let (status, body) = drive(&router, "GET", "/api/unknown").await;
        assert_eq!(status, 404);
        assert_eq!(body["error"], "not_found");
        assert_eq!(body["message"], "Route not found");
    }

    /// Regression test for the production router composition: the eight
    /// recognized-but-unported AI-transient operations must answer the
    /// documented 501 envelope (not the generic 404). A fallback-only
    /// sub-router loses to the outer 404 fallback when merged, so these
    /// paths are registered as explicit routes; this test drives the real
    /// `build_runtime_router` composition to lock that in.
    #[tokio::test]
    async fn ai_transient_paths_return_documented_501_envelope() {
        let router = test_router();
        let session = "0190c0e0-0000-7000-8000-000000000001";
        let memory = "0190c0e0-0000-7000-8000-000000000002";
        let cases: [(&str, String); 8] = [
            ("POST", format!("/api/sessions/{session}/understanding")),
            ("POST", format!("/api/sessions/{session}/extract")),
            ("POST", format!("/api/sessions/{session}/understand")),
            ("POST", format!("/api/sessions/{session}/understand-range")),
            ("POST", "/api/session-understanding/preview".to_owned()),
            ("POST", format!("/api/memories/{memory}/embed")),
            ("GET", format!("/api/memories/{memory}/evolution")),
            ("GET", format!("/api/sessions/{session}/reconstruction")),
        ];
        for (method, path) in &cases {
            let (status, body) =
                drive_with_body(&router, method, path, Some("{}".to_owned())).await;
            assert_eq!(status, 501, "unported path must be 501: {method} {path}");
            assert_eq!(body["error"], "not_implemented");
            assert_eq!(
                body["message"],
                "This AI-transient analysis path has not been ported to the Rust server yet; use the legacy backend for advisory analysis only. No canonical data was read or written."
            );
        }
        // Content type travels on the envelope for at least one path.
        let request = axum::http::Request::builder()
            .method("GET")
            .uri(format!("/api/memories/{memory}/evolution"))
            .body(Body::empty())
            .expect("valid request");
        let response = router
            .clone()
            .oneshot(request)
            .await
            .expect("router responds");
        assert_eq!(response.status().as_u16(), 501);
        let content_type = response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .expect("content type present")
            .to_str()
            .expect("content type is ASCII")
            .to_owned();
        assert!(
            content_type.contains("application/json"),
            "unexpected content type: {content_type}"
        );
        // A genuinely unknown route (and method) still answers 404.
        let (status, body) = drive(&router, "DELETE", "/api/does-not-exist").await;
        assert_eq!(status, 404);
        assert_eq!(body["error"], "not_found");
        assert_eq!(body["message"], "Route not found");
    }

    #[tokio::test]
    async fn shared_token_covers_both_route_families() {
        let proposal_service =
            ExternalProposalService::new(InMemoryLedger::new(), Box::new(chrono::Utc::now));
        let query_service =
            MemoryQueryService::new(InMemoryMemoryQueries::new(vec![], vec![], vec![]));
        let router = external_proposals_router(Arc::new(TransportState::new(
            proposal_service,
            Some("secret-token".to_owned()),
        )))
        .merge(memory_read_router(Arc::new(MemoryReadState::new(
            query_service,
            Some("secret-token".to_owned()),
        ))));
        let (status, _) = drive(&router, "GET", "/api/memories").await;
        assert_eq!(status, 401, "read family requires the token");
        let (status, _) = drive(&router, "POST", "/api/external-session-proposals").await;
        assert_eq!(status, 401, "intake family requires the token");
        for (path, expected) in [
            ("/api/memories", 200u16),
            ("/api/external-session-proposals/ses_demo123", 200u16),
        ] {
            let request = axum::http::Request::builder()
                .method("GET")
                .uri(path)
                .header("authorization", "Bearer secret-token")
                .body(Body::empty())
                .expect("valid request");
            let response = router
                .clone()
                .oneshot(request)
                .await
                .expect("router responds");
            assert_eq!(response.status().as_u16(), expected);
        }
    }

    async fn drive(router: &axum::Router, method: &str, uri: &str) -> (u16, serde_json::Value) {
        drive_with_body(router, method, uri, None).await
    }

    async fn drive_with_body(
        router: &axum::Router,
        method: &str,
        uri: &str,
        payload: Option<String>,
    ) -> (u16, serde_json::Value) {
        let builder = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        let request = match &payload {
            Some(body) => builder.body(Body::from(body.clone())),
            None => builder.body(Body::empty()),
        }
        .expect("valid request");
        let response = router
            .clone()
            .oneshot(request)
            .await
            .expect("router responds");
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes");
        let parsed = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("json body")
        };
        (status, parsed)
    }
}
