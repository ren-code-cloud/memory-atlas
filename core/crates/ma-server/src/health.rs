//! Health and readiness endpoints (contracts/core.openapi.yaml parity with
//! the incumbent Express server):
//!
//!   GET /health  (public) -> 200 {status:'ok',service:'memory-atlas-api'}
//!   GET /ready   (public) -> 200 {status:'ready',...} / 503 {status:'not_ready'}
//!
//! Both are public even when API_TOKEN is configured, mirroring the
//! incumbent (health/ready are not under /api).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use ma_storage::PersonalRepositoryService;
use sqlx::PgPool;

use crate::transport::with_security_headers;

#[derive(Clone)]
pub struct HealthState {
    pub pool: PgPool,
}

impl HealthState {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

pub fn health_router(state: Arc<HealthState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/ready", get(ready))
        .with_state(state)
}

async fn health() -> Response {
    with_security_headers(
        (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            r#"{"status":"ok","service":"memory-atlas-api"}"#,
        )
            .into_response(),
    )
}

async fn ready(State(state): State<Arc<HealthState>>) -> Response {
    let ok = sqlx::query("SELECT 1")
        .fetch_optional(&state.pool)
        .await
        .map(|row| row.is_some())
        .unwrap_or(false);
    if ok {
        with_security_headers(
            (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                r#"{"status":"ready","service":"memory-atlas-api"}"#,
            )
                .into_response(),
        )
    } else {
        with_security_headers(
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                r#"{"status":"not_ready","service":"memory-atlas-api"}"#,
            )
                .into_response(),
        )
    }
}

/// Health state for the standalone runtime (MVP-02A). It holds no
/// PostgreSQL pool and no configuration, path, credential or memory content.
#[derive(Clone)]
pub struct StandaloneHealthState {
    repository: Arc<PersonalRepositoryService>,
    serving: Arc<AtomicBool>,
}

impl StandaloneHealthState {
    pub fn new(repository: Arc<PersonalRepositoryService>, serving: Arc<AtomicBool>) -> Self {
        Self {
            repository,
            serving,
        }
    }
}

/// Public health and readiness for the standalone runtime.
///
/// Readiness is true only while the runtime is serving and the repository
/// supervisor answers. Both responses are fixed literals.
pub fn standalone_health_router(state: StandaloneHealthState) -> Router {
    Router::new()
        .route("/health", get(standalone_health))
        .route("/ready", get(standalone_ready))
        .with_state(state)
}

async fn standalone_health() -> Response {
    fixed_json(
        StatusCode::OK,
        r#"{"status":"ok","service":"memory-atlas"}"#,
    )
}

async fn standalone_ready(State(state): State<StandaloneHealthState>) -> Response {
    let ready = state.serving.load(Ordering::SeqCst) && state.repository.metrics().await.is_ok();
    if ready {
        fixed_json(
            StatusCode::OK,
            r#"{"status":"ready","service":"memory-atlas"}"#,
        )
    } else {
        fixed_json(
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"status":"not_ready","service":"memory-atlas"}"#,
        )
    }
}

/// Fixed JSON body with the shared security headers and no caching.
fn fixed_json(status: StatusCode, body: &'static str) -> Response {
    let mut response = (status, [(header::CONTENT_TYPE, "application/json")], body).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    with_security_headers(response)
}
