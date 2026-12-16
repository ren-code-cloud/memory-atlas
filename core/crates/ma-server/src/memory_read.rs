//! Read-only memory retrieval boundary: four contract-defined operations
//! (contracts/core.openapi.yaml) mirroring the TypeScript HTTP surface:
//!
//!   GET /api/memories                              (200|400)
//!   GET /api/memories/{memoryId}                   (200|400|404)
//!   GET /api/memories/{memoryId}/relationships     (200|400|404)
//!   GET /api/graph                                 (200|400)
//!
//! Mirrors server/src/api/httpServer.ts + requestValidation.ts down to
//! allowed query keys, validation order, defaults (corpus=canonical for the
//! list; the graph has no parameters at all), ordering, and error envelopes.
//! No SQL runs here; the query service delegates to the read port. Read-only
//! by construction: no handler can write canonical data, decide, or settle.
//!
//! Query-string semantics mirror Express 5's "simple" parser (the `querystring`
//! module): keys/values are percent-decoded, `+` stays literal, and repeated
//! keys surface as arrays — which the incumbent rejects with "<name> must be a
//! single query value" before any value validation.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use ma_application::memory_read::MemoryReadQuery;
use ma_application::port::MemoryQueryStore;
use ma_application::query::MemoryQueryService;

use crate::transport::{
    authorized_with_token, boundary_response, error_response, json_response, utf16_length,
    with_security_headers, BoundaryError, MAX_ID, MAX_TAG,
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

/// Router state for the read-only route family: the query service plus the
/// optional shared token (same bearer semantics as the proposal boundary).
pub struct MemoryReadState<Q: MemoryQueryStore> {
    pub service: MemoryQueryService<Q>,
    /// Shared bearer token (API_TOKEN). Compared timing-safely; never logged,
    /// never echoed, never returned to any caller.
    api_token: Option<String>,
}

impl<Q: MemoryQueryStore> MemoryReadState<Q> {
    pub fn new(service: MemoryQueryService<Q>, api_token: Option<String>) -> Self {
        Self { service, api_token }
    }
}

/// Builds the four read-only routes.
pub fn memory_read_router<Q>(state: Arc<MemoryReadState<Q>>) -> Router
where
    Q: MemoryQueryStore + Send + Sync + 'static,
{
    Router::new()
        .route("/api/memories", get(list_memories::<Q>))
        .route("/api/memories/{memoryId}", get(get_memory::<Q>))
        .route(
            "/api/memories/{memoryId}/relationships",
            get(memory_relationships::<Q>),
        )
        .route("/api/graph", get(graph::<Q>))
        .with_state(state)
}

// --- handlers ---------------------------------------------------------------

async fn list_memories<Q: MemoryQueryStore + Send + Sync + 'static>(
    State(state): State<Arc<MemoryReadState<Q>>>,
    headers: HeaderMap,
    raw_query: RawQuery,
) -> Response {
    with_security_headers(handle_list_memories(&state, &headers, raw_query.0.as_deref()).await)
}

async fn handle_list_memories<Q: MemoryQueryStore>(
    state: &Arc<MemoryReadState<Q>>,
    headers: &HeaderMap,
    raw_query: Option<&str>,
) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let query = match parse_memory_query(raw_query) {
        Ok(query) => query,
        Err(error) => return boundary_response(error),
    };
    match state.service.list(&query).await {
        Ok(memories) => json_response(StatusCode::OK, &memories),
        Err(error) => query_error_response(&error),
    }
}

async fn get_memory<Q: MemoryQueryStore + Send + Sync + 'static>(
    State(state): State<Arc<MemoryReadState<Q>>>,
    headers: HeaderMap,
    axum::extract::Path(memory_id): axum::extract::Path<String>,
) -> Response {
    with_security_headers(handle_get_memory(&state, &headers, &memory_id).await)
}

async fn handle_get_memory<Q: MemoryQueryStore>(
    state: &Arc<MemoryReadState<Q>>,
    headers: &HeaderMap,
    memory_id: &str,
) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let memory_id = match memory_id_param(memory_id) {
        Ok(id) => id,
        Err(error) => return boundary_response(error),
    };
    match state.service.get(&memory_id).await {
        Ok(Some(memory)) => json_response(StatusCode::OK, &memory),
        Ok(None) => not_found_response("Memory", &memory_id),
        Err(error) => query_error_response(&error),
    }
}

async fn memory_relationships<Q: MemoryQueryStore + Send + Sync + 'static>(
    State(state): State<Arc<MemoryReadState<Q>>>,
    headers: HeaderMap,
    axum::extract::Path(memory_id): axum::extract::Path<String>,
) -> Response {
    with_security_headers(handle_memory_relationships(&state, &headers, &memory_id).await)
}

async fn handle_memory_relationships<Q: MemoryQueryStore>(
    state: &Arc<MemoryReadState<Q>>,
    headers: &HeaderMap,
    memory_id: &str,
) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let memory_id = match memory_id_param(memory_id) {
        Ok(id) => id,
        Err(error) => return boundary_response(error),
    };
    match state.service.relationships(&memory_id).await {
        Ok(view) => json_response(StatusCode::OK, &view),
        Err(error) => query_error_response(&error),
    }
}

async fn graph<Q: MemoryQueryStore + Send + Sync + 'static>(
    State(state): State<Arc<MemoryReadState<Q>>>,
    headers: HeaderMap,
    raw_query: RawQuery,
) -> Response {
    with_security_headers(handle_graph(&state, &headers, raw_query.0.as_deref()).await)
}

async fn handle_graph<Q: MemoryQueryStore>(
    state: &Arc<MemoryReadState<Q>>,
    headers: &HeaderMap,
    raw_query: Option<&str>,
) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    // The incumbent calls assertQueryKeys(query, []) — every query key is
    // unsupported on the graph route.
    if let Some(unknown) = first_query_key(raw_query) {
        return boundary_response(BoundaryError::Validation(format!(
            "query contains unsupported field \"{unknown}\""
        )));
    }
    match state.service.graph().await {
        Ok(view) => json_response(StatusCode::OK, &view),
        Err(error) => query_error_response(&error),
    }
}

// --- error mapping ----------------------------------------------------------

/// QueryError taxonomy: NotFound -> 404 not_found with the incumbent's exact
/// message, Infra -> 500 internal_error with a generic message.
fn query_error_response(error: &ma_application::port::QueryError) -> Response {
    match error {
        ma_application::port::QueryError::NotFound { resource, id } => {
            not_found_response(resource, id)
        }
        ma_application::port::QueryError::Infra(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Unexpected failure",
        ),
    }
}

fn not_found_response(resource: &str, id: &str) -> Response {
    error_response(
        StatusCode::NOT_FOUND,
        "not_found",
        &format!("{resource} \"{id}\" was not found"),
    )
}

fn memory_id_param(value: &str) -> Result<String, BoundaryError> {
    let message = "memoryId must be a valid UUID".to_owned();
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

// --- query-string handling (mirrors Express 5 "simple" parsing) --------------

/// Percent-decodes one query component the way Node's `querystring` module
/// does: `%XX` escapes decode, invalid escapes stay literal, `+` stays
/// literal (only URLSearchParams treats `+` as space).
fn decode_component(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                decoded.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        decoded.push(byte);
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// First-appearance key order and single-value semantics, matching the
/// incumbent's `Object.keys` iteration over the parsed query object.
struct QueryPairs {
    keys: Vec<String>,
    values: Vec<(String, Vec<String>)>,
}

impl QueryPairs {
    fn parse(raw: Option<&str>) -> Self {
        let mut keys: Vec<String> = Vec::new();
        let mut values: Vec<(String, Vec<String>)> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for pair in raw.unwrap_or("").split('&') {
            if pair.is_empty() {
                continue;
            }
            let (key, value) = match pair.split_once('=') {
                Some((key, value)) => (decode_component(key), decode_component(value)),
                None => (decode_component(pair), String::new()),
            };
            if let Some(&slot) = index.get(&key) {
                values[slot].1.push(value);
            } else {
                index.insert(key.clone(), keys.len());
                keys.push(key.clone());
                values.push((key, vec![value]));
            }
        }
        Self { keys, values }
    }

    fn single(&self, name: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(key, _)| key == name)
            .and_then(|(_, values)| values.first())
            .map(|value| value.as_str())
    }

    fn count(&self, name: &str) -> usize {
        self.values
            .iter()
            .find(|(key, _)| key == name)
            .map_or(0, |(_, values)| values.len())
    }
}

fn first_query_key(raw_query: Option<&str>) -> Option<String> {
    QueryPairs::parse(raw_query).keys.into_iter().next()
}

fn query_value(pairs: &QueryPairs, name: &str) -> Result<Option<String>, BoundaryError> {
    match pairs.count(name) {
        0 => Ok(None),
        1 => Ok(pairs.single(name).map(|value| value.to_owned())),
        _ => Err(BoundaryError::Validation(format!(
            "{name} must be a single query value"
        ))),
    }
}

/// Mirrors the incumbent's full evaluation order: assertQueryKeys first, then
/// the handler's multi-value guards (projectId, corpus, then the spread-order
/// scope/status/type/tag), then parseMemoryQuery's value checks
/// (projectId, scope, status, type, tag, corpus).
fn parse_memory_query(raw_query: Option<&str>) -> Result<MemoryReadQuery, BoundaryError> {
    let pairs = QueryPairs::parse(raw_query);
    let unknown = pairs.keys.iter().find(|key| {
        !matches!(
            key.as_str(),
            "projectId" | "scope" | "status" | "type" | "tag" | "corpus"
        )
    });
    if let Some(unknown) = unknown {
        return Err(BoundaryError::Validation(format!(
            "query contains unsupported field \"{unknown}\""
        )));
    }
    let project_id = query_value(&pairs, "projectId")?;
    let corpus = query_value(&pairs, "corpus")?;
    let scope = query_value(&pairs, "scope")?;
    let status = query_value(&pairs, "status")?;
    let kind = query_value(&pairs, "type")?;
    let tag = query_value(&pairs, "tag")?;

    let project_id = match project_id.as_deref() {
        None => None,
        Some("null") => Some(None),
        Some(raw) => Some(Some(uuid_param(raw, "projectId")?)),
    };
    let scope = scope
        .map(|raw| enum_param(Some(&raw), "scope", &MEMORY_SCOPES))
        .transpose()?;
    let status = status
        .map(|raw| enum_param(Some(&raw), "status", &MEMORY_STATUSES))
        .transpose()?;
    let kind = kind
        .map(|raw| enum_param(Some(&raw), "type", &MEMORY_TYPES))
        .transpose()?;
    let tag = tag
        .map(|raw| required_param(Some(&raw), "tag", MAX_TAG))
        .transpose()?;
    let corpus = corpus
        .map(|raw| enum_param(Some(&raw), "corpus", &CORPUS_FILTERS))
        .transpose()?
        // Handler-level default, exactly like the incumbent:
        // `queryValue('corpus') ?? 'canonical'`.
        .or_else(|| Some("canonical".to_owned()));

    Ok(MemoryReadQuery {
        project_id,
        scope,
        status,
        kind,
        tag,
        corpus,
    })
}

fn required_param(value: Option<&str>, name: &str, max: usize) -> Result<String, BoundaryError> {
    let error = BoundaryError::Validation(format!(
        "{name} must be a non-empty string of at most {max} characters"
    ));
    match value {
        Some(raw) if !raw.trim().is_empty() && utf16_length(raw) <= max => Ok(raw.to_owned()),
        _ => Err(error),
    }
}

fn enum_param(value: Option<&str>, name: &str, allowed: &[&str]) -> Result<String, BoundaryError> {
    match value {
        Some(raw) if allowed.contains(&raw) => Ok(raw.to_owned()),
        _ => Err(BoundaryError::Validation(format!(
            "{name} must be one of: {}",
            allowed.join(", ")
        ))),
    }
}

fn uuid_param(value: &str, name: &str) -> Result<String, BoundaryError> {
    let message = format!("{name} must be a valid UUID");
    if value.len() > MAX_ID || !is_uuid_pattern(value) {
        return Err(BoundaryError::MalformedIdentifier(message));
    }
    Ok(value.to_owned())
}
