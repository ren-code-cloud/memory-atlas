//! Standards-compatible MCP surface (MA-MVP-C), served in-process by the
//! standalone Rust server (MA-MCP-READY R1).
//!
//! One accounts writer serves both the HTTP API and MCP: the stateless
//! core in [`McpHandler::handle_rpc`] takes an already-verified
//! [`AgentPrincipal`] plus its scopes and never touches credential
//! storage. Credential verification happens once per transport request
//! in the caller, against the same [`PasswordAuthority`] the standalone
//! state already holds, so revocation and rotation take effect
//! immediately and no second writer lock is ever taken.
//!
//! HTTP transport (`POST /mcp`, see [`router`]): stateless JSON-RPC 2.0,
//! one message object per request. Auth contract, deliberately one
//! consistent rule: a missing, malformed, unknown, suspended or revoked
//! bearer token fails closed at the transport with HTTP 401 and a
//! JSON-RPC error body (code `-32001`) for every `POST`, including
//! `initialize`. A valid token with insufficient scope keeps the
//! handler semantics: HTTP 200 with a JSON-RPC error (code `-32001`)
//! from `tools/call`. Notifications (no `id`) answer `202` with an
//! empty body after the same transport auth check. `GET /mcp` answers
//! `405` with a JSON-RPC error; there is no SSE stream. The stdio
//! `ma-mcp` binary is a thin bridge onto this endpoint and owns no
//! deployment state at all.
//!
//! There is deliberately no approve/publish/delete/archive tool: agents
//! may search, read, list, inspect status and store pending proposal
//! drafts that only the owner can adopt through the HTTP flow.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use ma_identity::{AgentPrincipal, PasswordAuthority};
use ma_storage::personal::{IMPORTANCE_LEVELS, KNOWLEDGE_TYPES, RELATIONSHIP_KINDS};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::personal_api::{
    execute_context_compile, execute_history, execute_index_status, execute_list, execute_read,
    execute_repository_status, execute_search, Actor, ApiError, ContextRequest, DraftInput,
    PersonalApiState, RelationshipInput, SearchRequest, MAX_BODY_BYTES,
};

const PROTOCOL_VERSION: &str = "2024-11-05";
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const INVALID_PARAMS: i64 = -32602;
const METHOD_NOT_FOUND: i64 = -32601;
const INSUFFICIENT_SCOPE: i64 = -32001;
const AUTH_MESSAGE: &str = "insufficient scope or invalid credential";

/// The eight agent tools. No approval or persistence tool exists.
const TOOL_NAMES: [&str; 8] = [
    "memory_search",
    "memory_context",
    "memory_get",
    "memory_list",
    "memory_history",
    "memory_propose",
    "repository_status",
    "index_status",
];

/// Stateless MCP core over one [`PersonalApiState`]. Holds no credential
/// and no authority: callers verify the bearer token per request and pass
/// the resulting principal and scopes to [`McpHandler::handle_rpc`].
#[derive(Clone)]
pub struct McpHandler {
    state: PersonalApiState,
    default_project_id: Option<String>,
}

impl McpHandler {
    pub fn new(state: PersonalApiState, default_project_id: Option<String>) -> Self {
        Self {
            state,
            default_project_id,
        }
    }

    /// Handles one already-parsed JSON-RPC message for an
    /// already-verified principal. `None` means no response is written
    /// (notifications). Scope checks for `tools/call` happen here;
    /// credential validity was established by the caller before this
    /// call, so an insufficient-scope failure is the only `-32001`
    /// this core can still produce.
    pub async fn handle_rpc(
        &self,
        principal: &AgentPrincipal,
        scopes: &[String],
        value: &Value,
    ) -> Option<Value> {
        // JSON-RPC: a message without an `id` is a notification and is
        // never answered, whatever its method. Auth already happened in
        // the caller, so silence here is the whole response.
        let Some(id) = value.get("id").cloned() else {
            return None;
        };
        // A request (id present) with a missing or non-string method is
        // an invalid request, echoed under that id.
        let Some(method) = value.get("method").and_then(Value::as_str) else {
            return Some(error(id, INVALID_REQUEST, "invalid request"));
        };
        match method {
            "initialize" => Some(result(id, initialize_result())),
            "notifications/initialized" => None,
            "ping" => Some(result(id, json!({}))),
            "tools/list" => Some(result(id, tools_list_result())),
            "tools/call" => Some(
                match self
                    .call_tool(principal, scopes, value.get("params").cloned())
                    .await
                {
                    Ok(tool_result) => result(id, tool_result),
                    Err(McpCallError::Auth) => error(id, INSUFFICIENT_SCOPE, AUTH_MESSAGE),
                    Err(McpCallError::InvalidParams(message)) => error(id, INVALID_PARAMS, message),
                    Err(McpCallError::ToolError(error)) => result(
                        id,
                        tool_error_text(&format!("{}: {}", error.code, error.message)),
                    ),
                },
            ),
            _ => Some(error(id, METHOD_NOT_FOUND, "method not found")),
        }
    }

    async fn call_tool(
        &self,
        agent: &AgentPrincipal,
        scopes: &[String],
        params: Option<Value>,
    ) -> Result<Value, McpCallError> {
        let params = params.ok_or(McpCallError::InvalidParams(
            "tools/call params are required",
        ))?;
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or(McpCallError::InvalidParams("tool name is required"))?;
        if !TOOL_NAMES.contains(&name) {
            // Tool-level failure, not a protocol error.
            return Ok(tool_error_text("unknown tool"));
        }
        let mut arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));
        if !arguments.is_object() {
            return Err(McpCallError::InvalidParams(
                "tool arguments must be an object",
            ));
        }
        // The caller verified the credential for this request already;
        // only the scope gate remains here (see module auth contract).
        let required: &[&str] = if name == "memory_propose" {
            &["read", "propose"]
        } else {
            &["read"]
        };
        if required
            .iter()
            .any(|scope| !scopes.iter().any(|owned| owned == scope))
        {
            return Err(McpCallError::Auth);
        }
        // Optional default project filter: filter only, never authority.
        if let (Some(default), Some(object)) = (
            self.default_project_id.as_deref(),
            arguments.as_object_mut(),
        ) {
            object
                .entry("projectId".to_owned())
                .or_insert_with(|| Value::String(default.to_owned()));
        }
        let actor = Actor::Agent(agent);
        let outcome: Result<Value, ApiError> = match name {
            "memory_search" => {
                let request: SearchRequest =
                    serde_json::from_value(arguments).map_err(|_| ApiError::invalid())?;
                match execute_search(&self.state, actor, request).await {
                    Ok(envelope) => Ok(serde_json::to_value(envelope).unwrap_or(Value::Null)),
                    Err(error) => Err(error),
                }
            }
            "memory_context" => {
                let request: ContextRequest =
                    serde_json::from_value(arguments).map_err(|_| ApiError::invalid())?;
                match execute_context_compile(&self.state, actor, request).await {
                    Ok(package) => Ok(serde_json::to_value(package).unwrap_or(Value::Null)),
                    Err(error) => Err(error),
                }
            }
            "memory_get" => {
                let memory_id = required_string(&arguments, "memoryId")?;
                match execute_read(&self.state, actor, &memory_id).await {
                    Ok(detail) => Ok(serde_json::to_value(detail).unwrap_or(Value::Null)),
                    Err(error) => Err(error),
                }
            }
            "memory_list" => {
                let project_id = optional_string(&arguments, "projectId");
                let cursor = optional_string(&arguments, "cursor");
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .map(|value| value as usize);
                match execute_list(&self.state, actor, project_id, None, cursor, limit).await {
                    Ok(envelope) => Ok(serde_json::to_value(envelope).unwrap_or(Value::Null)),
                    Err(error) => Err(error),
                }
            }
            "memory_history" => {
                let memory_id = required_string(&arguments, "memoryId")?;
                match execute_history(&self.state, actor, &memory_id).await {
                    Ok(detail) => Ok(serde_json::to_value(detail).unwrap_or(Value::Null)),
                    Err(error) => Err(error),
                }
            }
            "memory_propose" => match self.propose(agent, &arguments).await {
                Ok(value) => Ok(value),
                Err(error) => Err(error),
            },
            "repository_status" => match execute_repository_status(&self.state, actor).await {
                Ok(view) => Ok(serde_json::to_value(view).unwrap_or(Value::Null)),
                Err(error) => Err(error),
            },
            "index_status" => match execute_index_status(&self.state, actor).await {
                Ok(view) => Ok(serde_json::to_value(view).unwrap_or(Value::Null)),
                Err(error) => Err(error),
            },
            _ => unreachable!("tool name checked above"),
        };
        match outcome {
            Ok(value) => Ok(tool_ok_text(
                serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_owned()),
            )),
            Err(error) => Ok(tool_error_text(&format!(
                "{}: {}",
                error.code, error.message
            ))),
        }
    }

    async fn propose(&self, agent: &AgentPrincipal, arguments: &Value) -> Result<Value, ApiError> {
        let draft_value = arguments
            .get("draft")
            .cloned()
            .ok_or_else(ApiError::invalid)?;
        let mcp_draft: McpDraft =
            serde_json::from_value(draft_value).map_err(|_| ApiError::invalid())?;
        validate_mcp_draft(&mcp_draft)?;
        let project_id = mcp_draft.project_id.clone();
        let draft_input = DraftInput {
            title: mcp_draft.title,
            summary: mcp_draft.summary,
            content: mcp_draft.content,
            knowledge_type: mcp_draft.knowledge_type,
            importance: mcp_draft.importance.unwrap_or_else(|| "medium".to_owned()),
            confidence: mcp_draft.confidence,
            tags: mcp_draft.tags,
            feature_ids: mcp_draft.feature_ids,
            relationships: mcp_draft.relationships.map(|items| {
                items
                    .into_iter()
                    .map(|item| RelationshipInput {
                        target_memory_id: item.target_memory_id,
                        kind: item.kind,
                        note: item.note,
                    })
                    .collect()
            }),
            evidence: None,
        };
        let draft = draft_input.into_draft()?;
        let token = self
            .state
            .repository_service()
            .prepare_agent_proposal(agent, project_id, draft)
            .await
            .map_err(crate::personal_api::storage_error)?;
        Ok(json!({ "token": token, "status": "pending" }))
    }
}

// -- HTTP transport (MA-MCP-READY R1) ------------------------------------------

/// HTTP state for `/mcp`: the stateless core plus the one shared
/// authority from the standalone composition. Verification runs against
/// that authority in this process; there is exactly one accounts writer.
#[derive(Clone)]
struct McpHttpState {
    handler: McpHandler,
    authority: Arc<PasswordAuthority>,
}

/// Builds the `POST /mcp` router. It is merged into the standalone router
/// outside the personal API's cookie/CSRF `transport_guard`: bearer
/// clients authenticate here instead. The standalone server binds its
/// configured address (loopback by default, `127.0.0.1:9013` for
/// `ma-auth serve`); production use of this endpoint is local, like the
/// rest of the standalone surface.
pub fn router(state: PersonalApiState) -> Router {
    let http_state = McpHttpState {
        authority: state.authority().clone(),
        handler: McpHandler::new(state, None),
    };
    Router::new()
        .route("/mcp", post(mcp_post).get(mcp_get))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(http_state)
}

/// Extracts a bearer token: `Authorization: Bearer <token>`, scheme
/// case-insensitive, token trimmed of surrounding whitespace. Anything
/// else is no credential and fails closed at the transport.
fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    (!token.is_empty()).then(|| token.to_owned())
}

fn rpc_error_response(status: StatusCode, id: Value, code: i64, message: &str) -> Response {
    let mut response = (status, Json(error(id, code, message))).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// `POST /mcp`: one JSON-RPC message object per request.
///
/// Auth contract (one rule, see module docs): missing/invalid/revoked
/// bearer token -> HTTP 401 with a JSON-RPC `-32001` error body, for
/// every method including `initialize` and notifications. Valid token
/// plus insufficient scope -> HTTP 200 with the handler's `-32001`
/// error. Notifications with a valid token -> 202, empty body.
/// Malformed JSON after auth -> HTTP 200 with a `-32700` parse error;
/// a non-object body -> HTTP 200 with `-32600`.
async fn mcp_post(State(state): State<McpHttpState>, headers: HeaderMap, body: Bytes) -> Response {
    // The request id is reported even on transport auth failure, when it
    // is parseable; otherwise the error carries `null`.
    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let id = parsed
        .as_ref()
        .and_then(|value| value.get("id"))
        .cloned()
        .unwrap_or(Value::Null);
    let token = match bearer_token(&headers) {
        Some(token) => token,
        None => {
            return rpc_error_response(
                StatusCode::UNAUTHORIZED,
                id,
                INSUFFICIENT_SCOPE,
                AUTH_MESSAGE,
            )
        }
    };
    let (principal, scopes) = match state.authority.verify_integration_token(&token).await {
        Ok(verified) => verified,
        Err(_) => {
            return rpc_error_response(
                StatusCode::UNAUTHORIZED,
                id,
                INSUFFICIENT_SCOPE,
                AUTH_MESSAGE,
            )
        }
    };
    let Some(value) = parsed else {
        return rpc_error_response(StatusCode::OK, Value::Null, PARSE_ERROR, "parse error");
    };
    if !value.is_object() {
        return rpc_error_response(
            StatusCode::OK,
            Value::Null,
            INVALID_REQUEST,
            "invalid request",
        );
    }
    match state.handler.handle_rpc(&principal, &scopes, &value).await {
        Some(response) => {
            let mut response = Json(response).into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
            response
        }
        None => StatusCode::ACCEPTED.into_response(),
    }
}

/// `GET /mcp`: stateless mode has no SSE stream, so GET is refused.
async fn mcp_get() -> Response {
    let mut response = rpc_error_response(
        StatusCode::METHOD_NOT_ALLOWED,
        Value::Null,
        INVALID_REQUEST,
        "method not allowed",
    );
    response
        .headers_mut()
        .insert(header::ALLOW, header::HeaderValue::from_static("POST"));
    response
}

enum McpCallError {
    Auth,
    InvalidParams(&'static str),
    ToolError(ApiError),
}

impl From<ApiError> for McpCallError {
    fn from(error: ApiError) -> Self {
        Self::ToolError(error)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct McpDraft {
    title: String,
    summary: String,
    content: String,
    knowledge_type: String,
    importance: Option<String>,
    confidence: Option<f64>,
    project_id: Option<String>,
    tags: Option<Vec<String>>,
    feature_ids: Option<Vec<String>>,
    relationships: Option<Vec<McpRelationship>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct McpRelationship {
    target_memory_id: String,
    kind: String,
    note: Option<String>,
}

/// Mirror of the storage draft rules (`Store::validate` and
/// `Store::links` in ma-storage) at propose time, reusing the same
/// allowlist constants. Invalid drafts are rejected here with the
/// sanitized invalid-request error and never reach storage. Self-links
/// cannot be checked yet (the memory id is minted at human Prepare), so
/// the cheap basics mirrored are empty targets and duplicate
/// (kind, target) pairs, exactly as `links()` treats them.
fn contains_sensitive_material(text: &str) -> bool {
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
        return true;
    }
    let prefixes = [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "sk-proj-",
        "sk-ant-",
        "sk_live_",
        "sk_test_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "AKIA",
        "ASIA",
        "AIza",
    ];
    for token in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']' | '{' | '}'
            )
    }) {
        if let Some(prefix) = prefixes.iter().find(|p| token.starts_with(*p)) {
            let suffix = &token[prefix.len()..];
            let min_len = match *prefix {
                "AKIA" | "ASIA" => 16,
                "AIza" => 35,
                _ => 16,
            };
            if suffix.len() >= min_len
                && suffix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            {
                return true;
            }
        }
        // JWT structure: three base64url segments starting with eyJ.
        if token.starts_with("eyJ") {
            let parts: Vec<&str> = token.split('.').collect();
            if parts.len() == 3
                && parts.iter().all(|part| {
                    part.len() >= 10
                        && part
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
                })
            {
                return true;
            }
        }
        // URL with embedded non-placeholder password (scheme://user:pass@host).
        if let Some((_, rest)) = token.split_once("://") {
            if let Some((userinfo, host)) = rest.split_once('@') {
                if !host.is_empty() {
                    if let Some((user, pass)) = userinfo.split_once(':') {
                        let upper = pass.to_ascii_uppercase();
                        if !user.is_empty()
                            && pass.len() >= 8
                            && !upper.contains("EXAMPLE")
                            && !upper.contains("REDACTED")
                            && !upper.contains("PLACEHOLDER")
                            && !pass.starts_with('<')
                        {
                            return true;
                        }
                    }
                }
            }
        }
    }
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("authorization:") {
            let after = line[pos + "authorization:".len()..].trim();
            if let Some(rest) = after
                .strip_prefix("Bearer ")
                .or_else(|| after.strip_prefix("bearer "))
            {
                let cred = rest.split_whitespace().next().unwrap_or("");
                let upper = cred.to_ascii_uppercase();
                if cred.len() >= 16
                    && !cred.starts_with('<')
                    && !upper.starts_with("YOUR_")
                    && !upper.contains("EXAMPLE")
                    && !upper.contains("REDACTED")
                {
                    return true;
                }
            }
        }
        for key in [
            "api_key",
            "secret_key",
            "access_token",
            "private_key",
            "client_secret",
            "db_password",
        ] {
            if let Some(pos) = lower.find(key) {
                let after = line[pos + key.len()..].trim_start();
                if let Some(val) = after.strip_prefix('=').or_else(|| after.strip_prefix(':')) {
                    let cred = val
                        .trim()
                        .trim_matches(|c| matches!(c, '"' | '\'' | ',' | ';'));
                    let upper = cred.to_ascii_uppercase();
                    if cred.len() >= 16
                        && !cred.starts_with('<')
                        && !upper.starts_with("YOUR_")
                        && !upper.contains("EXAMPLE")
                        && !upper.contains("REDACTED")
                        && !upper.contains("PLACEHOLDER")
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// An invalid-request error naming the failing rule. The text is static, so
/// submitted draft content can never be echoed back.
fn invalid_draft(message: &'static str) -> ApiError {
    ApiError {
        message,
        ..ApiError::invalid()
    }
}

fn validate_mcp_draft(draft: &McpDraft) -> Result<(), ApiError> {
    if draft.title.trim().is_empty()
        || draft.summary.trim().is_empty()
        || draft.content.trim().is_empty()
    {
        return Err(invalid_draft(
            "title, summary and content must not be empty.",
        ));
    }
    if contains_sensitive_material(&draft.title)
        || contains_sensitive_material(&draft.summary)
        || contains_sensitive_material(&draft.content)
        || draft
            .tags
            .as_ref()
            .is_some_and(|tags| tags.iter().any(|tag| contains_sensitive_material(tag)))
    {
        return Err(invalid_draft(
            "The draft appears to contain a secret and was not stored.",
        ));
    }
    if !KNOWLEDGE_TYPES.contains(&draft.knowledge_type.as_str()) {
        return Err(invalid_draft(
            "knowledgeType is not an approved value; see the tool schema.",
        ));
    }
    if let Some(importance) = draft.importance.as_deref() {
        if !IMPORTANCE_LEVELS.contains(&importance) {
            return Err(invalid_draft(
                "importance is not an approved value; see the tool schema.",
            ));
        }
    }
    if let Some(relationships) = draft.relationships.as_ref() {
        let mut seen = std::collections::HashSet::new();
        for relationship in relationships {
            if relationship.target_memory_id.trim().is_empty()
                || !RELATIONSHIP_KINDS.contains(&relationship.kind.as_str())
                || !seen.insert((
                    relationship.kind.as_str(),
                    relationship.target_memory_id.as_str(),
                ))
            {
                return Err(invalid_draft(
                    "relationships need a target, an approved kind and no duplicates.",
                ));
            }
        }
    }
    Ok(())
}

fn required_string(arguments: &Value, key: &str) -> Result<String, ApiError> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(ApiError::invalid)
}

fn optional_string(arguments: &Value, key: &str) -> Option<String> {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn result(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn tool_ok_text(text: String) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_error_text(text: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": true
    })
}

fn initialize_result() -> Value {
    json!({
        "protocolVersion": PROTOCOL_VERSION,
        "capabilities": { "tools": {} },
        "serverInfo": {
            "name": "memory-atlas",
            "version": env!("CARGO_PKG_VERSION")
        }
    })
}

fn tools_list_result() -> Value {
    json!({
        "tools": [
            tool_schema("memory_search", "Search memories by keyword, semantic or hybrid mode.", json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "mode": { "type": "string", "enum": ["keyword", "semantic", "hybrid"] },
                    "projectId": { "type": "string" },
                    "includeShared": { "type": "boolean" },
                    "knowledgeType": { "type": "string" },
                    "importance": { "type": "string" },
                    "tags": { "type": "array", "items": { "type": "string" } },
                    "limit": { "type": "integer" }
                },
                "required": ["query"]
            })),
            tool_schema("memory_context", "Compile a bounded context package for a query.", json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "mode": { "type": "string", "enum": ["keyword", "semantic", "hybrid"] },
                    "projectId": { "type": "string" },
                    "includeShared": { "type": "boolean" },
                    "maxItems": { "type": "integer" },
                    "budgetChars": { "type": "integer" },
                    "budgetTokens": { "type": "integer" },
                    "includeContent": { "type": "boolean" }
                },
                "required": ["query"]
            })),
            tool_schema("memory_get", "Read one memory by id.", json!({
                "type": "object",
                "properties": { "memoryId": { "type": "string" } },
                "required": ["memoryId"]
            })),
            tool_schema("memory_list", "List memories, optionally filtered by project.", json!({
                "type": "object",
                "properties": {
                    "projectId": { "type": "string" },
                    "limit": { "type": "integer" },
                    "cursor": { "type": "string" }
                }
            })),
            tool_schema("memory_history", "Read the current revision of one memory by id.", json!({
                "type": "object",
                "properties": { "memoryId": { "type": "string" } },
                "required": ["memoryId"]
            })),
            tool_schema("memory_propose", "Store a pending draft for owner review. Never publishes.", json!({
                "type": "object",
                "properties": {
                    "draft": {
                        "type": "object",
                        "properties": {
                            "title": { "type": "string" },
                            "summary": { "type": "string" },
                            "content": { "type": "string" },
                            "knowledgeType": { "type": "string", "enum": KNOWLEDGE_TYPES },
                            "projectId": { "type": "string" },
                            "importance": { "type": "string", "enum": IMPORTANCE_LEVELS },
                            "tags": { "type": "array", "items": { "type": "string" } },
                            "relationships": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "targetMemoryId": { "type": "string" },
                                        "kind": { "type": "string", "enum": RELATIONSHIP_KINDS },
                                        "note": { "type": "string" }
                                    },
                                    "required": ["targetMemoryId", "kind"]
                                }
                            }
                        },
                        "required": ["title", "summary", "content", "knowledgeType"]
                    }
                },
                "required": ["draft"]
            })),
            tool_schema("repository_status", "Report the owner's repository status.", json!({
                "type": "object",
                "properties": {}
            })),
            tool_schema("index_status", "Report derived index status.", json!({
                "type": "object",
                "properties": {}
            })),
        ]
    })
}

fn tool_schema(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use ma_accounts::AccountsStore;
    use ma_identity::approval_store::{Choice, Command, Outcome};
    use ma_identity::{DeploymentRoot, SessionSecret};
    use ma_storage::personal::{
        Change, Draft, IndexMaintenance, Request, Response as StorageResponse,
    };
    use ma_storage::{new_uuid7, PersonalRepositoryService};

    use crate::auth::{initialize_local_deployment, AuthConfig, AuthState, CookieMode};

    const PASSWORD: &str = "synthetic mcp passphrase";
    const EMAIL: &str = "synthetic@example.test";
    const AUDIENCE: &str = "memory-atlas";

    struct TestRoot {
        path: PathBuf,
    }

    impl TestRoot {
        fn create(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let base = std::env::temp_dir().join("mvp-05-mcp-unit");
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
    }

    impl Drop for TestRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn deployment_for(root: &TestRoot) -> DeploymentRoot {
        DeploymentRoot::for_test_with_audience(root.path.as_path(), AUDIENCE)
    }

    fn auth_config() -> AuthConfig {
        AuthConfig::new(
            CookieMode::LoopbackHttp,
            vec!["http://127.0.0.1:9013".to_owned()],
            Vec::new(),
            16 * 1024,
            AUDIENCE,
        )
        .expect("auth config")
    }

    struct Fixture {
        service: Arc<PersonalRepositoryService>,
        authority: Arc<PasswordAuthority>,
        session: SessionSecret,
        token: String,
        readonly_token: String,
        revoked_token: String,
        // Declared last so the directory outlives the authorities.
        _root: TestRoot,
    }

    async fn publish(fixture: &Fixture, content: &str) -> String {
        let prepared = fixture
            .service
            .memory(
                &fixture.session,
                Request::Prepare(Change::Create {
                    project: None,
                    draft: Draft {
                        title: "MCP fixture".to_owned(),
                        summary: "summary".to_owned(),
                        content: content.to_owned(),
                        knowledge_type: "lesson".to_owned(),
                        importance: "medium".to_owned(),
                        ..Draft::default()
                    },
                }),
            )
            .await
            .expect("prepare");
        let StorageResponse::Prepared(review) = prepared else {
            panic!("expected prepared");
        };
        let mut candidate = review.candidate();
        candidate.action = Choice::Approve;
        let Outcome::Presented(prompt) = fixture
            .service
            .approval(&fixture.session, Command::Present(candidate))
            .await
            .expect("present")
        else {
            panic!("expected presented");
        };
        let Outcome::Committed(receipt) = fixture
            .service
            .approval(
                &fixture.session,
                Command::Decide {
                    prompt,
                    request: new_uuid7(),
                },
            )
            .await
            .expect("decide")
        else {
            panic!("expected committed");
        };
        let StorageResponse::Saved { memory, .. } = fixture
            .service
            .memory(
                &fixture.session,
                Request::Publish {
                    review,
                    operation: receipt.operation,
                },
            )
            .await
            .expect("publish")
        else {
            panic!("expected saved");
        };
        memory
    }

    fn state_for(fixture: &Fixture) -> PersonalApiState {
        PersonalApiState::new(
            fixture.service.clone(),
            AuthState::new(fixture.authority.clone(), auth_config()),
        )
    }

    fn handler_for(fixture: &Fixture) -> McpHandler {
        McpHandler::new(state_for(fixture), None)
    }

    /// Verifies a token exactly as a transport caller does before
    /// handing the principal to the stateless core.
    async fn verified(
        fixture: &Fixture,
        token: &str,
    ) -> Result<(AgentPrincipal, Vec<String>), ma_identity::IdentityError> {
        fixture.authority.verify_integration_token(token).await
    }

    async fn build(tag: &str) -> Fixture {
        let root = TestRoot::create(tag);
        let deployment = deployment_for(&root);
        let user_id =
            initialize_local_deployment(&deployment, "Synthetic Operator", EMAIL, PASSWORD, None)
                .expect("initialize");
        let (token, readonly_token, revoked_token) = {
            let mut store = AccountsStore::open(root.path.as_path()).expect("accounts store");
            let scopes = vec!["read".to_owned(), "propose".to_owned()];
            let (_integration_id, token) = store
                .issue_integration(&user_id, "test-client", &scopes)
                .expect("issue token");
            let (_id2, readonly) = store
                .issue_integration(&user_id, "test-client", &["read".to_owned()])
                .expect("issue readonly token");
            let (revoked_id, revoked) = store
                .issue_integration(&user_id, "test-client", &scopes)
                .expect("issue revoked token");
            store.revoke_integration(&revoked_id).expect("revoke token");
            (token, readonly, revoked)
        };
        let authority = Arc::new(PasswordAuthority::open(&deployment).expect("authority"));
        let service = Arc::new(
            PersonalRepositoryService::new(deployment, authority.clone()).expect("service"),
        );
        let issued = authority
            .login(EMAIL, PASSWORD, None, AUDIENCE)
            .expect("login");
        let session = issued.secret().clone();
        service
            .provision_personal_repository(&session)
            .await
            .expect("provision");
        // Install the derived keyword overlay once, mirroring the HTTP
        // fixtures. Search fails closed with Unavailable while the
        // overlay is absent, and later saves keep a ready overlay
        // consistent, so this must precede any publish the test searches.
        let rebuilt = service
            .memory(&session, Request::MaintainIndex(IndexMaintenance::Rebuild))
            .await
            .expect("index rebuild");
        let StorageResponse::Index(report) = rebuilt else {
            panic!("expected index report");
        };
        assert!(report.installed, "index rebuild must install the overlay");
        Fixture {
            _root: root,
            service,
            authority,
            session,
            token,
            readonly_token,
            revoked_token,
        }
    }

    /// One `tools/call` through the stateless core, verifying the token
    /// first exactly as the HTTP transport does per request.
    async fn call(
        fixture: &Fixture,
        handler: &McpHandler,
        token: &str,
        name: &str,
        arguments: Value,
    ) -> Value {
        let (principal, scopes) = verified(fixture, token).await.expect("verified token");
        handler
            .handle_rpc(
                &principal,
                &scopes,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": name, "arguments": arguments }
                }),
            )
            .await
            .expect("response")
    }

    async fn rpc(
        fixture: &Fixture,
        handler: &McpHandler,
        token: &str,
        value: &Value,
    ) -> Option<Value> {
        let (principal, scopes) = verified(fixture, token).await.expect("verified token");
        handler.handle_rpc(&principal, &scopes, value).await
    }

    fn tool_text(response: &Value) -> (bool, Value) {
        let result = response.get("result").expect("result");
        let is_error = result
            .get("isError")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let text = result
            .get("content")
            .and_then(|content| content.get(0))
            .and_then(|first| first.get("text"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let parsed = serde_json::from_str(&text).unwrap_or(Value::String(text));
        (is_error, parsed)
    }

    #[tokio::test]
    async fn initialize_shape_and_tools_list_are_exact() {
        let fixture = build("mcp-init").await;
        let handler = handler_for(&fixture);
        let token = fixture.token.clone();
        let init = rpc(
            &fixture,
            &handler,
            &token,
            &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        )
        .await
        .expect("initialize response");
        assert_eq!(init["result"]["protocolVersion"], "2024-11-05");
        assert_eq!(init["result"]["serverInfo"]["name"], "memory-atlas");
        assert!(init["result"]["capabilities"]["tools"].is_object());

        let list = rpc(
            &fixture,
            &handler,
            &token,
            &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
        )
        .await
        .expect("tools/list response");
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(
            names,
            vec![
                "memory_search",
                "memory_context",
                "memory_get",
                "memory_list",
                "memory_history",
                "memory_propose",
                "repository_status",
                "index_status"
            ]
        );
        for name in &names {
            assert!(!name.contains("approve"), "{name}");
            assert!(!name.contains("publish"), "{name}");
            assert!(!name.contains("delete"), "{name}");
            assert!(!name.contains("archive"), "{name}");
        }
        // Notifications are silent; unknown methods are protocol errors.
        // (Malformed-JSON parse errors are a transport concern now and
        // are covered by the HTTP endpoint tests below.)
        assert!(rpc(
            &fixture,
            &handler,
            &token,
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )
        .await
        .is_none());
        let unknown = rpc(
            &fixture,
            &handler,
            &token,
            &json!({ "jsonrpc": "2.0", "id": 9, "method": "bogus/method" }),
        )
        .await
        .expect("unknown response");
        assert_eq!(unknown["error"]["code"], -32601);
        // No id means notification for every method: always silent at
        // the core (transport auth already ran in the caller).
        for value in [
            json!({ "jsonrpc": "2.0", "method": "initialize", "params": {} }),
            json!({ "jsonrpc": "2.0", "method": "ping" }),
            json!({ "jsonrpc": "2.0", "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "method": "tools/call",
                    "params": { "name": "memory_search", "arguments": { "query": "x" } } }),
            json!({ "jsonrpc": "2.0", "method": "bogus/method" }),
        ] {
            assert!(
                rpc(&fixture, &handler, &token, &value).await.is_none(),
                "no-id message must be silent: {value}"
            );
        }
        // Missing or non-string method with an id is -32600, not silence.
        for value in [
            json!({ "jsonrpc": "2.0", "id": 10 }),
            json!({ "jsonrpc": "2.0", "id": 11, "method": 42 }),
        ] {
            let response = rpc(&fixture, &handler, &token, &value)
                .await
                .expect("invalid-request response");
            assert_eq!(response["error"]["code"], -32600, "{value}");
        }
        fixture.service.shutdown().await;
    }

    #[tokio::test]
    async fn search_roundtrip_and_propose_flow() {
        let fixture = build("mcp-search").await;
        let memory = publish(&fixture, "the needleterm routing body").await;
        let handler = handler_for(&fixture);
        let token = fixture.token.clone();

        let (is_error, body) = tool_text(
            &call(
                &fixture,
                &handler,
                &token,
                "memory_search",
                json!({ "query": "needleterm" }),
            )
            .await,
        );
        assert!(!is_error, "{body}");
        assert_eq!(body["results"].as_array().expect("results").len(), 1);
        assert_eq!(body["results"][0]["memory"]["id"], memory.as_str());

        let (is_error, body) = tool_text(
            &call(
                &fixture,
                &handler,
                &token,
                "memory_get",
                json!({ "memoryId": memory.as_str() }),
            )
            .await,
        );
        assert!(!is_error, "{body}");
        assert!(body["content"]
            .as_str()
            .unwrap_or("")
            .contains("needleterm"));

        let (is_error, proposed) = tool_text(
            &call(
                &fixture,
                &handler,
                &token,
                "memory_propose",
                json!({ "draft": {
                    "title": "Agent note",
                    "summary": "from agent",
                    "content": "agent proposed body",
                    "knowledgeType": "lesson"
                }}),
            )
            .await,
        );
        assert!(!is_error, "{proposed}");
        assert_eq!(proposed["status"], "pending");
        let token = proposed["token"].as_str().expect("proposal token");
        let listed = fixture
            .service
            .list_agent_proposals(&fixture.session)
            .await
            .expect("owner list");
        assert!(listed.iter().any(|item| item.token == token));
        fixture.service.shutdown().await;
    }

    #[tokio::test]
    async fn propose_rejects_invalid_draft_at_mcp_layer_and_stores_nothing() {
        let fixture = build("mcp-propose-invalid").await;
        let handler = handler_for(&fixture);
        let token = fixture.token.clone();
        for draft in [
            json!({ "title": "T", "summary": "S", "content": "body",
                    "knowledgeType": "not-a-knowledge-type" }),
            json!({ "title": "T", "summary": "S", "content": "body",
                    "knowledgeType": "lesson", "importance": "urgent" }),
            json!({ "title": "T", "summary": "S", "content": "body",
                    "knowledgeType": "lesson",
                    "relationships": [{ "targetMemoryId": "some-memory", "kind": "owns" }] }),
            json!({ "title": "T", "summary": "S", "content": "body",
                    "knowledgeType": "lesson",
                    "relationships": [
                        { "targetMemoryId": "dup-memory", "kind": "related_to" },
                        { "targetMemoryId": "dup-memory", "kind": "related_to" }
                    ] }),
        ] {
            let (is_error, body) = tool_text(
                &call(
                    &fixture,
                    &handler,
                    &token,
                    "memory_propose",
                    json!({ "draft": draft }),
                )
                .await,
            );
            assert!(is_error, "invalid draft accepted: {body}");
        }
        let listed = fixture
            .service
            .list_agent_proposals(&fixture.session)
            .await
            .expect("owner list");
        assert!(listed.is_empty(), "invalid drafts must never be stored");
        fixture.service.shutdown().await;
    }

    /// MA-DAILY-R1 R1-05: OpenCode proposed `knowledgeType: "bug-fix"` because
    /// the schema never listed the approved values, and the error did not say
    /// which field was wrong.
    #[tokio::test]
    async fn r1_05_propose_schema_lists_allowed_values_and_errors_name_the_field() {
        let fixture = build("mcp-propose-schema").await;
        let handler = handler_for(&fixture);
        let token = fixture.token.clone();
        let tools = tools_list_result();
        let propose = tools["tools"]
            .as_array()
            .expect("tools")
            .iter()
            .find(|tool| tool["name"] == "memory_propose")
            .expect("memory_propose schema");
        let draft = &propose["inputSchema"]["properties"]["draft"]["properties"];
        assert_eq!(draft["knowledgeType"]["enum"], json!(KNOWLEDGE_TYPES));
        assert_eq!(draft["importance"]["enum"], json!(IMPORTANCE_LEVELS));
        assert_eq!(
            draft["relationships"]["items"]["properties"]["kind"]["enum"],
            json!(RELATIONSHIP_KINDS)
        );

        let response = call(
            &fixture,
            &handler,
            &token,
            "memory_propose",
            json!({ "draft": { "title": "T", "summary": "S", "content": "body",
                               "knowledgeType": "bug-fix" } }),
        )
        .await;
        let text = response.to_string();
        assert!(text.contains("knowledgeType"), "{text}");
        assert!(!text.contains("bug-fix"), "draft content echoed: {text}");
        fixture.service.shutdown().await;
    }

    #[tokio::test]
    async fn propose_scope_gate_and_unknown_or_revoked_tokens_fail_closed() {
        let fixture = build("mcp-scope").await;
        let handler = handler_for(&fixture);
        // Valid read-only credential, insufficient scope: the core itself
        // answers -32001 (HTTP transport keeps this as a 200 error).
        let response = call(
            &fixture,
            &handler,
            &fixture.readonly_token,
            "memory_propose",
            json!({ "draft": {
                "title": "T", "summary": "S", "content": "body",
                "knowledgeType": "lesson"
            }}),
        )
        .await;
        assert_eq!(response["error"]["code"], -32001);

        // Unknown and revoked tokens never reach the core: caller-side
        // verification (the HTTP transport's per-request check) rejects
        // them, which the endpoint tests below assert as HTTP 401.
        assert!(verified(&fixture, "not-a-real-token").await.is_err());
        assert!(verified(&fixture, &fixture.revoked_token).await.is_err());
        fixture.service.shutdown().await;
    }

    // -- HTTP endpoint tests (MA-MCP-READY R1) --------------------------------
    //
    // The router built here shares the fixture's one service and one
    // authority, exactly as the standalone router does: simultaneous
    // HTTP-API and MCP sessions hold no second writer lock by
    // construction, so that safety is structural rather than tested by
    // contention here.

    fn http_router(fixture: &Fixture) -> axum::Router {
        crate::mcp::router(state_for(fixture))
    }

    async fn post_mcp(
        app: &axum::Router,
        token: Option<&str>,
        body: &str,
    ) -> (axum::http::StatusCode, Option<Value>, String) {
        let authorization = token.map(|token| format!("Bearer {token}"));
        post_mcp_auth(app, authorization.as_deref(), body).await
    }

    async fn post_mcp_auth(
        app: &axum::Router,
        authorization: Option<&str>,
        body: &str,
    ) -> (axum::http::StatusCode, Option<Value>, String) {
        use tower::ServiceExt;
        let mut builder = axum::http::Request::builder()
            .method("POST")
            .uri("/mcp")
            .header("content-type", "application/json");
        if let Some(authorization) = authorization {
            builder = builder.header("authorization", authorization);
        }
        let request = builder
            .body(axum::body::Body::from(body.to_owned()))
            .expect("request");
        let response = app.clone().oneshot(request).await.expect("mcp response");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("response body");
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let parsed = serde_json::from_str(&text).ok();
        (status, parsed, text)
    }

    #[tokio::test]
    async fn http_initialize_tools_list_notification_and_get_refusal() {
        let fixture = build("mcp-http-init").await;
        let app = http_router(&fixture);
        let token = fixture.token.clone();

        let (status, body, _) = post_mcp(
            &app,
            Some(&token),
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let body = body.expect("initialize json");
        assert_eq!(body["result"]["protocolVersion"], "2024-11-05");

        let (status, body, _) = post_mcp(
            &app,
            Some(&token),
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let body = body.expect("tools/list json");
        let names: Vec<&str> = body["result"]["tools"]
            .as_array()
            .expect("tools array")
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str))
            .collect();
        assert_eq!(names.len(), 8);
        assert_eq!(names[0], "memory_search");

        // Notifications with a valid token: 202, empty body.
        let (status, _, text) = post_mcp(
            &app,
            Some(&token),
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::ACCEPTED);
        assert!(text.is_empty(), "{text}");

        // Malformed JSON after auth: 200 with a JSON-RPC parse error.
        let (status, body, _) = post_mcp(&app, Some(&token), "{not json").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body.expect("parse error json")["error"]["code"], -32700);

        // GET is refused: stateless mode has no SSE stream.
        use tower::ServiceExt;
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/mcp")
                    .body(axum::body::Body::empty())
                    .expect("get request"),
            )
            .await
            .expect("get response");
        assert_eq!(
            response.status(),
            axum::http::StatusCode::METHOD_NOT_ALLOWED
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("get body");
        let parsed: Value = serde_json::from_slice(&bytes).expect("get error json");
        assert!(parsed["error"]["code"].is_i64(), "{parsed}");
        fixture.service.shutdown().await;
    }

    #[tokio::test]
    async fn http_missing_invalid_and_revoked_bearer_are_401_for_every_method() {
        let fixture = build("mcp-http-auth").await;
        let app = http_router(&fixture);

        // Missing bearer on initialize: transport auth failure, HTTP 401
        // with a -32001 JSON-RPC error body carrying the request id.
        let (status, body, _) = post_mcp(
            &app,
            None,
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        let body = body.expect("auth error json");
        assert_eq!(body["id"], 1);
        assert_eq!(body["error"]["code"], -32001);

        // Unknown token on tools/call and revoked token on initialize
        // take the same transport path.
        let (status, body, _) = post_mcp(
            &app,
            Some("not-a-real-token"),
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"x"}}}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        assert_eq!(body.expect("auth error json")["error"]["code"], -32001);

        let (status, body, _) = post_mcp(
            &app,
            Some(&fixture.revoked_token),
            r#"{"jsonrpc":"2.0","id":3,"method":"initialize"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        assert_eq!(body.expect("auth error json")["error"]["code"], -32001);
        fixture.service.shutdown().await;
    }

    #[tokio::test]
    async fn http_notification_auth_and_no_id_silence_and_invalid_request() {
        let fixture = build("mcp-http-notif").await;
        let app = http_router(&fixture);
        let token = fixture.token.clone();

        // Unauthenticated notification: transport auth precedes dispatch,
        // so even a no-id message is 401, never silent 202.
        let (status, body, _) = post_mcp(
            &app,
            None,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        assert_eq!(body.expect("auth error json")["error"]["code"], -32001);

        // Lowercase `bearer` scheme is the same credential.
        let authorization = format!("bearer {token}");
        let (status, body, _) = post_mcp_auth(
            &app,
            Some(&authorization),
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(
            body.expect("initialize json")["result"]["protocolVersion"],
            "2024-11-05"
        );

        // Non-object body with a valid token: -32600.
        let (status, body, _) = post_mcp(&app, Some(&token), r#"[1,2,3]"#).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let body = body.expect("invalid request json");
        assert_eq!(body["error"]["code"], -32600);
        assert_eq!(body["id"], Value::Null);

        // Object without a method but with an id: -32600 echoing the id.
        let (status, body, _) = post_mcp(&app, Some(&token), r#"{"jsonrpc":"2.0","id":5}"#).await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let body = body.expect("invalid request json");
        assert_eq!(body["error"]["code"], -32600);
        assert_eq!(body["id"], 5);

        // Non-string method with an id: also -32600, never silent 202.
        let (status, body, _) = post_mcp(
            &app,
            Some(&token),
            r#"{"jsonrpc":"2.0","id":6,"method":42}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let body = body.expect("invalid request json");
        assert_eq!(body["error"]["code"], -32600);
        assert_eq!(body["id"], 6);

        // No-id initialize and no-id tools/call are notifications:
        // 202 with an empty body, and no tool runs.
        for request in [
            r#"{"jsonrpc":"2.0","method":"initialize","params":{}}"#,
            r#"{"jsonrpc":"2.0","method":"tools/call","params":{"name":"memory_search","arguments":{"query":"x"}}}"#,
        ] {
            let (status, _, text) = post_mcp(&app, Some(&token), request).await;
            assert_eq!(status, axum::http::StatusCode::ACCEPTED, "{request}");
            assert!(text.is_empty(), "{request}: {text}");
        }
        fixture.service.shutdown().await;
    }

    #[tokio::test]
    async fn http_wrong_scope_propose_is_200_with_32001_error() {
        let fixture = build("mcp-http-scope").await;
        let app = http_router(&fixture);
        // Valid token, insufficient scope: handler semantics, HTTP 200.
        let (status, body, _) = post_mcp(
            &app,
            Some(&fixture.readonly_token),
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_propose","arguments":{"draft":{"title":"T","summary":"S","content":"body","knowledgeType":"lesson"}}}}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body.expect("scope error json")["error"]["code"], -32001);
        fixture.service.shutdown().await;
    }

    #[tokio::test]
    async fn http_memory_search_roundtrip_on_fixture_deployment() {
        let fixture = build("mcp-http-search").await;
        let memory = publish(&fixture, "the httneedle routing body").await;
        let app = http_router(&fixture);
        let (status, body, _) = post_mcp(
            &app,
            Some(&fixture.token),
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"httneedle"}}}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let (is_error, body) = tool_text(&body.expect("search response"));
        assert!(!is_error, "{body}");
        assert_eq!(body["results"].as_array().expect("results").len(), 1);
        assert_eq!(body["results"][0]["memory"]["id"], memory.as_str());
        fixture.service.shutdown().await;
    }

    #[tokio::test]
    async fn ma_daily_02_propose_deduplicates_pending_draft_and_rejects_secrets() {
        let fixture = build("ma-daily-02-propose").await;
        let app = http_router(&fixture);
        let good_payload = r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"memory_propose","arguments":{"draft":{"title":"Serialize WSL builds","summary":"Avoid lock contention in Cargo","content":"Run Cargo builds serially with CARGO_BUILD_JOBS=1.\n\nProvenance: proposed by opencode (pending human review).","knowledgeType":"convention","tags":["source:opencode","wsl"]}}}}"#;

        let (s1, b1, _) = post_mcp(&app, Some(&fixture.token), good_payload).await;
        assert_eq!(s1, axum::http::StatusCode::OK);
        let (err1, res1) = tool_text(&b1.expect("first propose json"));
        assert!(!err1, "{res1}");
        assert_eq!(res1["status"], "pending");
        let token1 = res1["token"].as_str().expect("token1").to_owned();

        // Duplicate identical draft returns the same pending token without creating a second inbox item.
        let (s2, b2, _) = post_mcp(&app, Some(&fixture.token), good_payload).await;
        assert_eq!(s2, axum::http::StatusCode::OK);
        let (err2, res2) = tool_text(&b2.expect("second propose json"));
        assert!(!err2, "{res2}");
        assert_eq!(res2["token"].as_str(), Some(token1.as_str()));

        let pending = fixture
            .service
            .list_agent_proposals(&fixture.session)
            .await
            .expect("list pending");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].token, token1);

        // Proposals never auto-publish: canonical memory list remains empty.
        let listed = fixture
            .service
            .memory(
                &fixture.session,
                Request::List {
                    project: None,
                    scope: None,
                    after: None,
                    limit: Some(20),
                },
            )
            .await
            .expect("list memories");
        match listed {
            StorageResponse::Listed { documents, .. } => assert!(documents.is_empty()),
            _ => panic!("expected Listed"),
        }

        // High-precision secret/credential drafts are rejected at the MCP boundary.
        let secret_payloads = [
            r#"{"jsonrpc":"2.0","id":11,"method":"tools/call","params":{"name":"memory_propose","arguments":{"draft":{"title":"Key leak","summary":"Private key","content":"-----BEGIN RSA PRIVATE KEY-----\nMIIEpA","knowledgeType":"lesson"}}}}"#,
            r#"{"jsonrpc":"2.0","id":12,"method":"tools/call","params":{"name":"memory_propose","arguments":{"draft":{"title":"GH token","summary":"Token","content":"ghp_1234567890abcdefghij1234567890abcdef","knowledgeType":"lesson"}}}}"#,
            r#"{"jsonrpc":"2.0","id":13,"method":"tools/call","params":{"name":"memory_propose","arguments":{"draft":{"title":"DB URL","summary":"Conn","content":"postgres://admin:superSecretPass99@db.local:5432/app","knowledgeType":"lesson"}}}}"#,
            r#"{"jsonrpc":"2.0","id":14,"method":"tools/call","params":{"name":"memory_propose","arguments":{"draft":{"title":"Bearer","summary":"Header","content":"Authorization: Bearer live_token_value_1234567890abcdef","knowledgeType":"lesson"}}}}"#,
        ];
        for payload in secret_payloads {
            let (status, body, _) = post_mcp(&app, Some(&fixture.token), payload).await;
            assert_eq!(status, axum::http::StatusCode::OK);
            let (is_err, res) = tool_text(&body.expect("secret reject json"));
            assert!(is_err, "expected secret rejection, got {res}");
            let rendered = res.to_string();
            assert!(!rendered.contains("PRIVATE KEY"));
            assert!(!rendered.contains("ghp_"));
            assert!(!rendered.contains("superSecretPass99"));
            assert!(!rendered.contains("live_token_value"));
        }

        // Still only the 1 valid pending draft exists.
        let pending_after = fixture
            .service
            .list_agent_proposals(&fixture.session)
            .await
            .expect("list pending after");
        assert_eq!(pending_after.len(), 1);

        fixture.service.shutdown().await;
    }
}
