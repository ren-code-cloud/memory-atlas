//! Health and readiness endpoints (contracts/core.openapi.yaml parity with
//! the incumbent Express server):
//!
//!   GET /health  (public) -> 200 {status:'ok',service:'memory-atlas-api'}
//!   GET /ready   (public) -> 200 {status:'ready',...} / 503 {status:'not_ready'}
//!
//! Both are public even when API_TOKEN is configured, mirroring the
//! incumbent (health/ready are not under /api).

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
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
