//! Explicitly unported AI-transient routes (documented, not silent).
//!
//! These incumbent endpoints require the Python AI orchestration port
//! (understanding, extraction, embeddings, evolution analysis), which has no
//! Rust equivalent yet. They answer 501 `not_implemented` with a stable
//! envelope so callers degrade gracefully; every canonical governance,
//! persistence, retrieval, and graph path IS implemented in Rust.
//!
//!   POST /api/sessions/{id}/understanding
//!   POST /api/sessions/{id}/extract
//!   POST /api/sessions/{id}/understand
//!   POST /api/sessions/{id}/understand-range
//!   POST /api/session-understanding/preview
//!   POST /api/memories/{id}/embed
//!   GET  /api/memories/{id}/evolution
//!   GET  /api/sessions/{id}/reconstruction

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;

use crate::state::ApiState;
use crate::transport::{authorized_with_token, error_response, with_security_headers};

/// Explicit routes for the eight recognized-but-unported AI-transient
/// operations. Each path+method pair is registered directly (not via a
/// merged fallback) so the production router composition serves the
/// documented 501 envelope: a fallback-only sub-router loses to the outer
/// 404 fallback when merged, which previously shadowed every path below
/// with a generic "Route not found".
pub fn ai_fallback_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route(
            "/api/sessions/{sessionId}/understanding",
            post(not_implemented),
        )
        .route("/api/sessions/{sessionId}/extract", post(not_implemented))
        .route(
            "/api/sessions/{sessionId}/understand",
            post(not_implemented),
        )
        .route(
            "/api/sessions/{sessionId}/understand-range",
            post(not_implemented),
        )
        .route("/api/session-understanding/preview", post(not_implemented))
        .route("/api/memories/{memoryId}/embed", post(not_implemented))
        .route("/api/memories/{memoryId}/evolution", get(not_implemented))
        .route(
            "/api/sessions/{sessionId}/reconstruction",
            get(not_implemented),
        )
        .with_state(state)
}

async fn not_implemented(State(state): State<Arc<ApiState>>, headers: HeaderMap) -> Response {
    with_security_headers(handle_not_implemented(&state, &headers))
}

fn handle_not_implemented(state: &ApiState, headers: &HeaderMap) -> Response {
    if authorized_with_token(&state.api_token, headers).is_err() {
        // Auth runs before body parsing on the canonical families; the
        // unported paths keep the same order.
        return error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication is required",
        );
    }
    // Routing guarantees only the eight recognized-but-unported operations
    // reach this handler, so the documented 501 envelope always applies.
    (
        StatusCode::NOT_IMPLEMENTED,
        [(
            axum::http::header::CONTENT_TYPE,
            "application/json",
        )],
        r#"{"error":"not_implemented","message":"This AI-transient analysis path has not been ported to the Rust server yet; use the legacy backend for advisory analysis only. No canonical data was read or written."}"#,
    )
        .into_response()
}
