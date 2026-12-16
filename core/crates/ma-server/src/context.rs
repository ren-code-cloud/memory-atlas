//! Context compilation (plugin + frontend parity, lexical tier):
//!
//!   POST /api/context/compile   (200|400)
//!
//! Runs the incumbent's query validation and compiles a bounded package from
//! lexical search over canonical memories. Semantic ranking and applicability
//! annotations are honestly omitted (retrievedVia provider "rust-lexical");
//! the response keeps the contract-required keys (query, items, omitted,
//! rendered, meta) so existing consumers degrade gracefully, never crash.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use serde_json::Value;

use crate::catalog::memory_view_json;
use crate::state::ApiState;
use crate::transport::{
    authorized_with_token, error_response, json_response, parse_json_body, with_security_headers,
};

pub fn context_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route("/api/context/compile", post(compile))
        .with_state(state)
}

async fn compile(State(state): State<Arc<ApiState>>, headers: HeaderMap, body: Bytes) -> Response {
    with_security_headers(handle_compile(&state, &headers, &body).await)
}

async fn handle_compile(state: &ApiState, headers: &HeaderMap, body: &Bytes) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let root = match value.as_object() {
        Some(root) => root,
        None => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "body must be a JSON object",
            )
        }
    };
    let query = match root.get("query").and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() && raw.len() <= 512 => raw.trim().to_owned(),
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "query must be a non-empty string of at most 512 characters",
            )
        }
    };
    let limit = match root.get("limit") {
        None | Some(Value::Null) => 8,
        Some(Value::Number(n)) => match n.as_i64() {
            Some(value) if (1..=50).contains(&value) => value as usize,
            _ => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "validation_failed",
                    "limit must be an integer between 1 and 50",
                )
            }
        },
        Some(_) => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "limit must be an integer between 1 and 50",
            )
        }
    };

    let tokens: Vec<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| token.len() >= 3)
        .map(|token| token.to_lowercase())
        .take(10)
        .collect();
    if tokens.is_empty() {
        return json_response(
            StatusCode::OK,
            &serde_json::json!({
                "query": query, "items": [], "omitted": 0,
                "rendered": "No memories matched the query.",
                "meta": { "retrievedVia": { "provider": "rust-lexical", "model": "none" } },
            }),
        );
    }

    let like = format!("%{}%", tokens.join("%"));
    let rows = match sqlx::query(
        "SELECT id FROM memories WHERE status = 'active' AND (title ILIKE $1 OR summary ILIKE $1) \
         ORDER BY created_at DESC LIMIT $2",
    )
    .bind(&like)
    .bind(limit as i64 + 1)
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(_) => {
            return error_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Unexpected failure",
            )
        }
    };
    let omitted = rows.len().saturating_sub(limit);
    let mut items = Vec::new();
    for (rank, row) in rows.iter().take(limit).enumerate() {
        use sqlx::Row;
        let Ok(id) = row.try_get::<sqlx::types::Uuid, _>("id") else {
            continue;
        };
        let Ok(Some(view)) = memory_view_json(&state.pool, &id).await else {
            continue;
        };
        items.push(serde_json::json!({
            "rank": rank,
            "memoryId": id.to_string(),
            "type": view.get("type").cloned().unwrap_or(Value::String("lesson".into())),
            "title": view.get("title").cloned().unwrap_or(Value::String(String::new())),
            "summary": view.get("summary").cloned().unwrap_or(Value::String(String::new())),
            "content": view.get("content").cloned().unwrap_or(Value::String(String::new())),
            "tags": view.get("tags").cloned().unwrap_or(Value::Array(vec![])),
            "origin": view.get("origin").cloned().unwrap_or(Value::String("human".into())),
            "scope": view.get("scope").cloned().unwrap_or(Value::String("global".into())),
            "projectId": view.get("projectId").cloned().unwrap_or(Value::Null),
            "similarity": 0.5,
            "provenance": {
                "sources": view.get("sources").cloned().unwrap_or(Value::Array(vec![])),
                "retrievedVia": { "provider": "rust-lexical", "model": "none" },
            },
        }));
    }
    let rendered = if items.is_empty() {
        "No memories matched the query.".to_owned()
    } else {
        items
            .iter()
            .map(|item| {
                format!(
                    "- {}: {}",
                    item.get("title").and_then(Value::as_str).unwrap_or(""),
                    item.get("summary").and_then(Value::as_str).unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    json_response(
        StatusCode::OK,
        &serde_json::json!({
            "query": query,
            "items": items,
            "omitted": omitted,
            "rendered": rendered,
            "meta": { "retrievedVia": { "provider": "rust-lexical", "model": "none" }, "lexicalOnly": true },
        }),
    )
}
