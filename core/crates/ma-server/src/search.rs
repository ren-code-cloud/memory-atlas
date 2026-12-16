//! Hybrid search boundary: POST /api/memories/search (contracts/
//! core.openapi.yaml operationId hybridSearchMemories). Mirrors the
//! TypeScript boundary (httpServer.ts + requestValidation.ts parseSearch)
//! down to allowed keys, validation order, bounds, and error envelopes,
//! then delegates every retrieval rule to ma-application's
//! HybridSearchService. No SQL runs here; the handler is read-only: no
//! embedding write, no memory write, no decision path.

use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{body::Bytes, Router};
use ma_application::retrieval::{HybridSearchService, RetrievalError, SearchRequest};
use serde_json::Value;

use crate::transport::{
    authorized_with_token, boundary_response, error_response, json_response, parse_json_body,
    utf16_length, with_security_headers, BoundaryError, MAX_ID, MAX_TAG,
};

const MEMORY_TYPES: [&str; 9] = [
    "decision",
    "requirement",
    "constraint",
    "problem",
    "root_cause",
    "solution",
    "lesson",
    "technical_knowledge",
    "unresolved_work",
];
const MEMORY_SCOPES: [&str; 2] = ["project", "global"];
const MEMORY_STATUSES: [&str; 4] = ["active", "superseded", "invalidated", "archived"];
const CORPUS_FILTERS: [&str; 3] = ["canonical", "fixture", "all"];

fn js_trim(value: &str) -> &str {
    value.trim_matches(ma_application::memory::is_js_whitespace)
}

/// Router state for the hybrid search route: the service plus the optional
/// shared token (same bearer semantics as the other families).
pub struct SearchState<S, X, E, P>
where
    S: ma_application::port::MemoryQueryStore + Clone,
    X: ma_application::port::MemoryLexicalSearch,
    E: ma_application::port::MemoryEmbeddingSearch,
    P: ma_application::port::EmbeddingPort,
{
    pub service: HybridSearchService<S, X, E, P>,
    /// Shared bearer token (API_TOKEN). Compared timing-safely; never logged,
    /// never echoed, never returned to any caller.
    api_token: Option<String>,
}

impl<
        S: ma_application::port::MemoryQueryStore + Clone,
        X: ma_application::port::MemoryLexicalSearch,
        E: ma_application::port::MemoryEmbeddingSearch,
        P: ma_application::port::EmbeddingPort,
    > SearchState<S, X, E, P>
{
    pub fn new(service: HybridSearchService<S, X, E, P>, api_token: Option<String>) -> Self {
        Self { service, api_token }
    }
}

/// Builds the hybrid search route.
pub fn search_router<S, X, E, P>(state: Arc<SearchState<S, X, E, P>>) -> Router
where
    S: ma_application::port::MemoryQueryStore + Clone + Send + Sync + 'static,
    X: ma_application::port::MemoryLexicalSearch + Send + Sync + 'static,
    E: ma_application::port::MemoryEmbeddingSearch + Send + Sync + 'static,
    P: ma_application::port::EmbeddingPort + Send + Sync + 'static,
{
    Router::new()
        .route("/api/memories/search", post(hybrid_search::<S, X, E, P>))
        .with_state(state)
}

async fn hybrid_search<S, X, E, P>(
    State(state): State<Arc<SearchState<S, X, E, P>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response
where
    S: ma_application::port::MemoryQueryStore + Clone + Send + Sync + 'static,
    X: ma_application::port::MemoryLexicalSearch + Send + Sync + 'static,
    E: ma_application::port::MemoryEmbeddingSearch + Send + Sync + 'static,
    P: ma_application::port::EmbeddingPort + Send + Sync + 'static,
{
    with_security_headers(handle_search(&state, &headers, &body).await)
}

async fn handle_search<S, X, E, P>(
    state: &Arc<SearchState<S, X, E, P>>,
    headers: &HeaderMap,
    body: &Bytes,
) -> Response
where
    S: ma_application::port::MemoryQueryStore + Clone,
    X: ma_application::port::MemoryLexicalSearch,
    E: ma_application::port::MemoryEmbeddingSearch,
    P: ma_application::port::EmbeddingPort,
{
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let request = match parse_search(&value) {
        Ok(request) => request,
        Err(error) => return boundary_response(error),
    };
    match state.service.search(&request).await {
        Ok(outcome) => json_response(StatusCode::OK, &outcome),
        Err(error) => retrieval_error_response(&error),
    }
}

/// RetrievalError taxonomy → incumbent envelopes.
fn retrieval_error_response(error: &RetrievalError) -> Response {
    match error {
        RetrievalError::Validation(message) => {
            error_response(StatusCode::BAD_REQUEST, "validation_failed", message)
        }
        RetrievalError::NotFound { resource, id } => error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            &format!("{resource} \"{id}\" was not found"),
        ),
        RetrievalError::Embedding(provider_error) => embedding_error_response(provider_error),
        RetrievalError::Infra(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Unexpected failure",
        ),
    }
}

/// Incumbent mapping: timeout→504, rate_limit→429, unavailable→502,
/// everything else→500; envelope `embedding_<kind>`; provider echoed or null.
fn embedding_error_response(error: &ma_application::port::EmbeddingProviderError) -> Response {
    let status = match error.kind {
        ma_application::port::EmbeddingFailureKind::Timeout => StatusCode::GATEWAY_TIMEOUT,
        ma_application::port::EmbeddingFailureKind::RateLimit => StatusCode::TOO_MANY_REQUESTS,
        ma_application::port::EmbeddingFailureKind::Unavailable => StatusCode::BAD_GATEWAY,
        ma_application::port::EmbeddingFailureKind::Malformed
        | ma_application::port::EmbeddingFailureKind::DimensionMismatch => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    let provider = error
        .provider
        .clone()
        .map_or_else(|| Value::Null, Value::String);
    let payload = serde_json::json!({
        "error": format!("embedding_{}", error.kind.envelope_suffix()),
        "provider": provider,
        "message": "Embedding provider request failed",
    })
    .to_string();
    (
        status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        payload,
    )
        .into_response()
}

// --- body validation (mirrors parseSearch, requestValidation.ts) --------------

/// Mirrors parseSearch: allowed keys, then sequential value checks in the
/// incumbent's order.
fn parse_search(value: &Value) -> Result<SearchRequest, BoundaryError> {
    let body = match value {
        Value::Object(map) => map,
        _ => {
            return Err(BoundaryError::Validation(
                "body must be a JSON object".to_owned(),
            ))
        }
    };
    for key in body.keys() {
        if !matches!(
            key.as_str(),
            "query" | "limit" | "statuses" | "projectId" | "scope" | "type" | "tag" | "corpus"
        ) {
            return Err(BoundaryError::Validation(format!(
                "body contains unsupported field \"{key}\""
            )));
        }
    }
    let query = match body.get("query") {
        Some(Value::String(raw)) => raw.clone(),
        _ => {
            return Err(BoundaryError::Validation(
                "query must be a string".to_owned(),
            ))
        }
    };
    if js_trim(&query).is_empty() || utf16_length(&query) > 512 {
        return Err(BoundaryError::Validation(
            "query must contain 1 to 512 characters".to_owned(),
        ));
    }
    let limit = match body.get("limit") {
        None => None,
        Some(limit) => Some(integer_in_range(limit, "limit", 1, 50)?),
    };
    let statuses = match body.get("statuses") {
        None => None,
        Some(Value::Array(entries)) => {
            if entries.is_empty() || entries.len() > 10 {
                return Err(BoundaryError::Validation(
                    "statuses must be a non-empty array".to_owned(),
                ));
            }
            let mut parsed = Vec::with_capacity(entries.len());
            for entry in entries {
                let raw = match entry {
                    Value::String(raw) => raw,
                    _ => {
                        return Err(BoundaryError::Validation(format!(
                            "statuses[] must be one of: {}",
                            MEMORY_STATUSES.join(", ")
                        )))
                    }
                };
                if !MEMORY_STATUSES.contains(&raw.as_str()) {
                    return Err(BoundaryError::Validation(format!(
                        "statuses[] must be one of: {}",
                        MEMORY_STATUSES.join(", ")
                    )));
                }
                parsed.push(raw.clone());
            }
            Some(parsed)
        }
        Some(_) => {
            return Err(BoundaryError::Validation(
                "statuses must be a non-empty array".to_owned(),
            ))
        }
    };
    let project_id = match body.get("projectId") {
        Some(Value::Null) => Some(None),
        None => None,
        Some(Value::String(raw)) => Some(Some(uuid_param(raw, "projectId")?)),
        Some(_) => {
            return Err(BoundaryError::MalformedIdentifier(
                "projectId must be a valid UUID".to_owned(),
            ))
        }
    };
    let scope = match body.get("scope") {
        None => None,
        Some(Value::String(raw)) if MEMORY_SCOPES.contains(&raw.as_str()) => Some(raw.clone()),
        Some(_) => {
            return Err(BoundaryError::Validation(format!(
                "scope must be one of: {}",
                MEMORY_SCOPES.join(", ")
            )))
        }
    };
    let kind = match body.get("type") {
        None => None,
        Some(Value::String(raw)) if MEMORY_TYPES.contains(&raw.as_str()) => Some(raw.clone()),
        Some(_) => {
            return Err(BoundaryError::Validation(format!(
                "type must be one of: {}",
                MEMORY_TYPES.join(", ")
            )))
        }
    };
    let tag = match body.get("tag") {
        None => None,
        Some(Value::String(raw)) => {
            if js_trim(raw).is_empty() || utf16_length(raw) > MAX_TAG {
                return Err(BoundaryError::Validation(format!(
                    "tag must be a non-empty string of at most {MAX_TAG} characters"
                )));
            }
            Some(raw.clone())
        }
        Some(_) => {
            return Err(BoundaryError::Validation(format!(
                "tag must be a non-empty string of at most {MAX_TAG} characters"
            )))
        }
    };
    let corpus = match body.get("corpus") {
        None => None,
        Some(Value::String(raw)) if CORPUS_FILTERS.contains(&raw.as_str()) => Some(raw.clone()),
        Some(_) => {
            return Err(BoundaryError::Validation(format!(
                "corpus must be one of: {}",
                CORPUS_FILTERS.join(", ")
            )))
        }
    };
    Ok(SearchRequest {
        query,
        limit,
        statuses,
        project_id,
        scope,
        kind,
        tag,
        corpus,
    })
}

/// JS Number semantics for the limit field: typeof number, integer, range.
fn integer_in_range(value: &Value, name: &str, min: i64, max: i64) -> Result<i64, BoundaryError> {
    let error =
        || BoundaryError::Validation(format!("{name} must be an integer between {min} and {max}"));
    let Some(Value::Number(number)) = Some(value) else {
        return Err(error());
    };
    let Some(fraction) = number.as_f64() else {
        return Err(error());
    };
    if !fraction.is_finite() || fraction.fract() != 0.0 {
        return Err(error());
    }
    if !(min as f64..=max as f64).contains(&fraction) {
        return Err(error());
    }
    Ok(fraction as i64)
}

fn uuid_param(value: &str, name: &str) -> Result<String, BoundaryError> {
    let message = format!("{name} must be a valid UUID");
    if value.len() > MAX_ID || !is_uuid_pattern(value) {
        return Err(BoundaryError::MalformedIdentifier(message));
    }
    Ok(value.to_owned())
}

/// Hand-written matcher for
/// /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.
fn is_uuid_pattern(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !(byte.is_ascii_digit()
                    || (b'a'..=b'f').contains(byte)
                    || (b'A'..=b'F').contains(byte))
                {
                    return false;
                }
            }
        }
    }
    true
}
