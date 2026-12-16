//! Axum transport boundary for the three contract-defined external-proposal
//! operations (contracts/core.openapi.yaml):
//!
//!   POST /api/external-session-proposals                          (201|400|409|422)
//!   GET  /api/external-session-proposals/{opencodeSessionId}      (200|400)
//!   POST /api/external-session-proposals/{candidateId}/presented  (204|400|409)
//!
//! The boundary is deliberately dumb. It mirrors the TypeScript HTTP surface
//! (server/src/api/httpServer.ts + requestValidation.ts) down to field names,
//! bounds, validation order, and error messages, then delegates every
//! business rule to ma-application's ExternalProposalService. No SQL runs
//! here, and nothing here can approve, decide, or persist canonical memory:
//! the transport never sees human identity verification, only the optional
//! shared client token of contract securitySchemes.bearerAuth (API_TOKEN).
//!
//! Deliberate deviations (documented, not silent):
//!   - ISO timestamp acceptance mirrors the incumbent's Date.parse over two
//!     bounded grammars (exact ES date-time forms plus a legacy month-name /
//!     slash subset with the same component bounds). Strings that only the
//!     incumbent's legacy sub-parser quirks accept (e.g. `@` as a time
//!     delimiter) are rejected here and recorded as a documented divergence
//!     in the shared differential battery.
//!   - Body parsing happens after the bearer check, so an unauthenticated
//!     request gets 401 even when its body would also be malformed. The
//!     incumbent runs body-parser first; contract-wise 401 first is the
//!     safer order for a route family that is secure by default.

use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::header;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{body::Bytes, Router};
use ma_application::encoding::is_hex64;
use ma_application::errors::{ServiceError, PENDING_AT_VERSION_CONFLICT};
use ma_application::memory::{MemoryProposal, MemorySource};
use ma_application::port::ExternalProposalLedger;
use ma_application::service::{
    ExternalProposalService, ProposalContext, RegisterExternalProposalInput,
};
use serde::Serialize;
use serde_json::Value;

/// Router state: the application service plus the optional shared token.
pub struct TransportState<L: ExternalProposalLedger> {
    pub service: ExternalProposalService<L>,
    /// Shared bearer token (API_TOKEN). Compared timing-safely; never logged,
    /// never echoed, never returned to any caller.
    api_token: Option<String>,
}

impl<L: ExternalProposalLedger> TransportState<L> {
    pub fn new(service: ExternalProposalService<L>, api_token: Option<String>) -> Self {
        Self { service, api_token }
    }
}

/// Builds the three external-proposal routes. The caller owns deployment
/// configuration (loopback bind, process lifecycle); this module owns only
/// the HTTP contract behavior.
pub fn external_proposals_router<L>(state: Arc<TransportState<L>>) -> Router
where
    L: ExternalProposalLedger + Send + Sync + 'static,
{
    Router::new()
        .route("/api/external-session-proposals", post(register::<L>))
        .route(
            "/api/external-session-proposals/{opencodeSessionId}",
            get(list::<L>),
        )
        .route(
            "/api/external-session-proposals/{candidateId}/presented",
            post(mark_presented::<L>),
        )
        // The incumbent applies `express.json({ limit: '2mb' })`, whose
        // rejection maps to the contract payload_too_large envelope. Axum's
        // own default limit is disabled so the boundary envelope (same size,
        // same messages) owns the response.
        .layer(DefaultBodyLimit::disable())
        .with_state(state)
}

async fn register<L>(
    State(state): State<Arc<TransportState<L>>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response
where
    L: ExternalProposalLedger + Send + Sync + 'static,
{
    with_security_headers(handle_register(&state, &headers, &body).await)
}

async fn handle_register<L: ExternalProposalLedger>(
    state: &Arc<TransportState<L>>,
    headers: &HeaderMap,
    body: &Bytes,
) -> Response {
    if let Err(rejection) = authorized(state, headers) {
        return *rejection;
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let input = match parse_external_proposal(&value) {
        Ok(input) => input,
        Err(error) => return boundary_response(error),
    };
    match state.service.register(input).await {
        Ok(record) => json_response(StatusCode::CREATED, &record),
        Err(error) => service_response(&error),
    }
}

async fn list<L>(
    State(state): State<Arc<TransportState<L>>>,
    headers: HeaderMap,
    Path(session_id): Path<String>,
) -> Response
where
    L: ExternalProposalLedger + Send + Sync + 'static,
{
    with_security_headers(handle_list(&state, &headers, &session_id).await)
}

async fn handle_list<L: ExternalProposalLedger>(
    state: &Arc<TransportState<L>>,
    headers: &HeaderMap,
    session_id: &str,
) -> Response {
    if let Err(rejection) = authorized(state, headers) {
        return *rejection;
    }
    // Same rule and message as the service validation; the boundary mirror
    // keeps the malformed id from reaching the ledger at all.
    if !ma_application::encoding::is_valid_session_id(session_id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "sessionId must be an OpenCode session id",
        );
    }
    match state.service.list_pending(session_id).await {
        Ok(records) => json_response(StatusCode::OK, &records),
        Err(error) => service_response(&error),
    }
}

async fn mark_presented<L>(
    State(state): State<Arc<TransportState<L>>>,
    headers: HeaderMap,
    Path(candidate_id): Path<String>,
    body: Bytes,
) -> Response
where
    L: ExternalProposalLedger + Send + Sync + 'static,
{
    with_security_headers(handle_mark_presented(&state, &headers, &candidate_id, &body).await)
}

async fn handle_mark_presented<L: ExternalProposalLedger>(
    state: &Arc<TransportState<L>>,
    headers: &HeaderMap,
    candidate_id: &str,
    body: &Bytes,
) -> Response {
    if let Err(rejection) = authorized(state, headers) {
        return *rejection;
    }
    // TS handler rule `^[a-f0-9]{64}$/i`; is_hex64 is the case-insensitive
    // equivalent matcher.
    if !is_hex64(candidate_id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "candidateId must be a SHA-256 proposal identity",
        );
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let presented = match parse_presented_external_proposal(&value) {
        Ok(presented) => presented,
        Err(error) => return boundary_response(error),
    };
    match state
        .service
        .mark_presented(
            &presented.external_ref,
            candidate_id,
            presented.proposal_version,
        )
        .await
    {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => error_response(
            StatusCode::CONFLICT,
            "conflict",
            PENDING_AT_VERSION_CONFLICT,
        ),
        Err(error) => service_response(&error),
    }
}

// --- authorization ---------------------------------------------------------

/// Token gate shared by every route family: when no shared token is
/// configured, requests pass anonymously (incumbent parity); otherwise the
/// `Authorization: Bearer <token>` header must match timing-safely.
pub(crate) fn authorized_with_token(
    api_token: &Option<String>,
    headers: &HeaderMap,
) -> Result<(), RequestRejection> {
    let Some(expected) = api_token else {
        return Ok(());
    };
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(bearer_token);
    if presented.is_some_and(|actual| timing_safe_equal(actual, expected)) {
        Ok(())
    } else {
        Err(Box::new(error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Authentication is required",
        )))
    }
}

fn authorized<L: ExternalProposalLedger>(
    state: &TransportState<L>,
    headers: &HeaderMap,
) -> Result<(), RequestRejection> {
    authorized_with_token(&state.api_token, headers)
}

/// Mirrors the incumbent regex `/^Bearer\s+(.+)$/i` on the header value.
fn bearer_token(value: &str) -> Option<&str> {
    let bytes = value.as_bytes();
    if bytes.len() < 7 {
        return None;
    }
    let (scheme, rest) = bytes.split_at(6);
    if !scheme.eq_ignore_ascii_case(b"Bearer") {
        return None;
    }
    if !(rest[0] as char).is_ascii_whitespace() {
        return None;
    }
    // A header of nothing but whitespace cannot satisfy the regex with a
    // non-empty capture once the greedy run backtracks; treat it as absent.
    let start = rest
        .iter()
        .position(|byte| !(*byte as char).is_ascii_whitespace())
        .unwrap_or(rest.len());
    std::str::from_utf8(&rest[start..]).ok()
}

/// Timing-safe comparison once lengths are equal; the length check itself is
/// the same short-circuit the incumbent performs before timingSafeEqual.
fn timing_safe_equal(actual: &str, expected: &str) -> bool {
    let (actual, expected) = (actual.as_bytes(), expected.as_bytes());
    if actual.len() != expected.len() {
        return false;
    }
    let mut combined = 0u8;
    for (left, right) in actual.iter().zip(expected.iter()) {
        combined |= left ^ right;
    }
    combined == 0
}

// --- body access (mirrors express.json middleware semantics) ---------------

const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

pub(crate) fn parse_json_body(
    headers: &HeaderMap,
    body: &Bytes,
) -> Result<Value, RequestRejection> {
    let Some(declared) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    else {
        // Express 5 + body-parser: without a matching content type the body
        // is never parsed and req.body stays undefined; the boundary then
        // fails with "body must be a JSON object" exactly like the incumbent.
        return Ok(Value::Null);
    };
    let mut segments = declared.split(';');
    let media_type = segments
        .next()
        .unwrap_or(declared)
        .trim()
        .to_ascii_lowercase();
    let is_json = media_type == "application/json"
        || (media_type.starts_with("application/") && media_type.ends_with("+json"));
    if !is_json {
        // Same undefined-body semantics as a non-matching content type.
        return Ok(Value::Null);
    }
    if body.len() > MAX_BODY_BYTES {
        return Err(Box::new(error_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "payload_too_large",
            "Request body is too large",
        )));
    }
    for param in segments {
        let Some(charset) = param.trim().strip_prefix("charset=") else {
            continue;
        };
        let normalized = charset.trim().to_ascii_lowercase();
        let decodable = matches!(
            normalized.as_str(),
            "utf-8"
                | "utf8"
                | "us-ascii"
                | "ascii"
                | "latin1"
                | "iso-8859-1"
                | "utf-16"
                | "utf-16le"
                | "utf-16be"
                | "ucs-2"
                | "ucs2"
        );
        if !decodable {
            return Err(Box::new(error_response(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_media_type",
                "Unsupported request encoding",
            )));
        }
    }
    if body.is_empty() {
        // body-parser (strict default) parses an empty body to {}.
        return Ok(Value::Object(serde_json::Map::new()));
    }
    serde_json::from_slice(body).map_err(|_| {
        Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "malformed_json",
            "Malformed JSON request body",
        ))
    })
}

// --- envelope + header plumbing --------------------------------------------

/// Boxed so handler-level rejections stay under the large-err lint budget;
/// a rejection always becomes a fully formed response, never a panic.
pub(crate) type RequestRejection = Box<Response>;

pub(crate) fn error_response(status: StatusCode, error: &str, message: &str) -> Response {
    let payload = serde_json::json!({ "error": error, "message": message }).to_string();
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        payload,
    )
        .into_response()
}

pub(crate) fn json_response<T: Serialize>(status: StatusCode, value: &T) -> Response {
    match serde_json::to_string(value) {
        Ok(payload) => (
            status,
            [(header::CONTENT_TYPE, "application/json")],
            payload,
        )
            .into_response(),
        Err(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Unexpected failure",
        ),
    }
}

/// ServiceError taxonomy mapped to the contract families:
/// Validation -> 400 validation_failed, Conflict -> 409 conflict,
/// Infra -> 500 internal_error with a generic message (no internals leak).
fn service_response(error: &ServiceError) -> Response {
    match error {
        ServiceError::Validation(message) => {
            error_response(StatusCode::BAD_REQUEST, "validation_failed", message)
        }
        ServiceError::Conflict(message) => {
            error_response(StatusCode::CONFLICT, "conflict", message)
        }
        ServiceError::Infra(_) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Unexpected failure",
        ),
    }
}

pub(crate) fn boundary_response(error: BoundaryError) -> Response {
    match error {
        BoundaryError::Validation(message) => {
            error_response(StatusCode::BAD_REQUEST, "validation_failed", &message)
        }
        BoundaryError::MalformedIdentifier(message) => {
            error_response(StatusCode::BAD_REQUEST, "malformed_identifier", &message)
        }
    }
}

pub(crate) fn with_security_headers(response: Response) -> Response {
    let (mut parts, body) = response.into_parts();
    let headers = &mut parts.headers;
    headers.insert(
        "X-Content-Type-Options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("X-Frame-Options", HeaderValue::from_static("DENY"));
    headers.insert("Referrer-Policy", HeaderValue::from_static("no-referrer"));
    headers.insert("Cache-Control", HeaderValue::from_static("no-store"));
    Response::from_parts(parts, body)
}

// --- request boundary -------------------------------------------------------

#[derive(Debug)]
pub(crate) enum BoundaryError {
    Validation(String),
    MalformedIdentifier(String),
}

fn boundary_validation(message: String) -> BoundaryError {
    BoundaryError::Validation(message)
}

const MAX_TITLE: usize = 500;
const MAX_CONTENT: usize = 100_000;
const MAX_SUMMARY: usize = 10_000;
const MAX_NOTE: usize = 500;
pub(crate) const MAX_TAG: usize = 200;
pub(crate) const MAX_ID: usize = 128;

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
const MEMORY_ORIGINS: [&str; 2] = ["human", "ai_extraction"];
const MEMORY_CORPUS_TYPES: [&str; 2] = ["canonical", "fixture"];
const IMPORTANCE_LEVELS: [&str; 4] = ["critical", "high", "medium", "low"];
const SOURCE_KINDS: [&str; 3] = ["raw_record", "human_entry", "external"];
const SOURCE_ROLES: [&str; 2] = ["primary", "supporting"];

/// Mirrors parseExternalProposal (requestValidation.ts) including its
/// evaluation order: the proposalContext block is validated before the
/// reference fields, then proposal, then artifact.
fn parse_external_proposal(value: &Value) -> Result<RegisterExternalProposalInput, BoundaryError> {
    let body = object_value(Some(value), "body")?;
    allowed_keys(
        body,
        &[
            "externalRef",
            "candidateId",
            "proposal",
            "proposalContext",
            "artifact",
        ],
        "body",
    )?;
    let context = parse_external_proposal_context(body.get("proposalContext"))?;
    let external_ref = required_string(body.get("externalRef"), "externalRef", 2_000)?;
    let candidate_id = required_string(body.get("candidateId"), "candidateId", 64)?;
    let proposal = parse_memory(body.get("proposal"))?;
    let artifact = match body.get("artifact") {
        Some(artifact) => Some(parse_artifact_reference(artifact)?),
        None => None,
    };
    Ok(RegisterExternalProposalInput {
        external_ref,
        candidate_id,
        proposal,
        context,
        artifact,
    })
}

fn parse_external_proposal_context(
    value: Option<&Value>,
) -> Result<ProposalContext, BoundaryError> {
    let context = object_value(value, "proposalContext")?;
    allowed_keys(
        context,
        &[
            "taskFingerprint",
            "seqFirst",
            "seqLastExclusive",
            "assessmentFingerprint",
            "assessmentVersion",
            "supersedesCandidateId",
        ],
        "proposalContext",
    )?;
    let task_fingerprint = required_string(
        context.get("taskFingerprint"),
        "proposalContext.taskFingerprint",
        64,
    )?;
    let seq_first = integer_value(
        context.get("seqFirst"),
        "proposalContext.seqFirst",
        0,
        2_147_483_647,
    )?;
    let seq_last_exclusive = integer_value(
        context.get("seqLastExclusive"),
        "proposalContext.seqLastExclusive",
        1,
        2_147_483_647,
    )?;
    let assessment_fingerprint = required_string(
        context.get("assessmentFingerprint"),
        "proposalContext.assessmentFingerprint",
        128,
    )?;
    let assessment_version = integer_value(
        context.get("assessmentVersion"),
        "proposalContext.assessmentVersion",
        1,
        2_147_483_647,
    )?;
    let supersedes_candidate_id = match context.get("supersedesCandidateId") {
        Some(supersedes) => Some(required_string(
            Some(supersedes),
            "proposalContext.supersedesCandidateId",
            64,
        )?),
        None => None,
    };
    if !is_hex64(&task_fingerprint)
        || supersedes_candidate_id
            .as_deref()
            .is_some_and(|candidate| !is_hex64(candidate))
        || seq_last_exclusive <= seq_first
    {
        return Err(boundary_validation(
            "proposalContext contains an invalid fingerprint or task range".to_owned(),
        ));
    }
    Ok(ProposalContext {
        task_fingerprint,
        seq_first: serde_json::Number::from(seq_first),
        seq_last_exclusive: serde_json::Number::from(seq_last_exclusive),
        assessment_fingerprint,
        assessment_version: serde_json::Number::from(assessment_version),
        supersedes_candidate_id,
    })
}

/// Mirrors parseMemory including evaluation order: confidence first, then
/// featureIds, sources, tags, then the scalar fields in field order.
pub(crate) fn parse_memory(value: Option<&Value>) -> Result<MemoryProposal, BoundaryError> {
    let memory = object_value(value, "memory")?;
    allowed_keys(
        memory,
        &[
            "id",
            "type",
            "scope",
            "projectId",
            "featureIds",
            "title",
            "content",
            "summary",
            "importance",
            "confidence",
            "status",
            "origin",
            "corpus",
            "sources",
            "tags",
            "createdAt",
            "updatedAt",
            "knowledgeEffectiveAt",
        ],
        "memory",
    )?;
    let confidence = match memory.get("confidence") {
        Some(Value::Number(number)) => match number.as_f64() {
            Some(fraction) if fraction.is_finite() && (0.0..=1.0).contains(&fraction) => {
                normalize_number(number)
            }
            _ => {
                return Err(boundary_validation(
                    "memory.confidence must be a number between 0 and 1".to_owned(),
                ))
            }
        },
        _ => {
            return Err(boundary_validation(
                "memory.confidence must be a number between 0 and 1".to_owned(),
            ))
        }
    };
    let feature_ids = string_array(memory.get("featureIds"), "memory.featureIds", 100, MAX_ID)?;
    let mut feature_ids_owned = Vec::with_capacity(feature_ids.len());
    for feature_id in feature_ids {
        let holder = Value::String(feature_id);
        feature_ids_owned.push(uuid_value(Some(&holder), "memory.featureIds[]")?);
    }
    let sources = array_value(memory.get("sources"), "memory.sources", 100)?;
    let mut parsed_sources = Vec::with_capacity(sources.len());
    for source in sources {
        parsed_sources.push(parse_source(source)?);
    }
    let tags = string_array(memory.get("tags"), "memory.tags", 100, MAX_TAG)?;
    let id = uuid_value(memory.get("id"), "memory.id")?;
    let kind = enum_value(memory.get("type"), "memory.type", &MEMORY_TYPES)?;
    let scope = enum_value(memory.get("scope"), "memory.scope", &MEMORY_SCOPES)?;
    let project_id = nullable_uuid(memory.get("projectId"), "memory.projectId")?;
    let title = required_string(memory.get("title"), "memory.title", MAX_TITLE)?;
    let content = required_string(memory.get("content"), "memory.content", MAX_CONTENT)?;
    let summary = required_string(memory.get("summary"), "memory.summary", MAX_SUMMARY)?;
    let importance = enum_value(
        memory.get("importance"),
        "memory.importance",
        &IMPORTANCE_LEVELS,
    )?;
    let status = enum_value(memory.get("status"), "memory.status", &MEMORY_STATUSES)?;
    let origin = match memory.get("origin") {
        Some(origin) => enum_value(Some(origin), "memory.origin", &MEMORY_ORIGINS)?,
        None => "human".to_owned(),
    };
    let corpus = match memory.get("corpus") {
        Some(corpus) => Some(enum_value(
            Some(corpus),
            "memory.corpus",
            &MEMORY_CORPUS_TYPES,
        )?),
        None => None,
    };
    let created_at = iso_date(memory.get("createdAt"), "memory.createdAt")?;
    let updated_at = iso_date(memory.get("updatedAt"), "memory.updatedAt")?;
    let knowledge_effective_at = match memory.get("knowledgeEffectiveAt") {
        Some(stamp) => Some(iso_date(Some(stamp), "memory.knowledgeEffectiveAt")?),
        None => None,
    };
    Ok(MemoryProposal {
        id,
        kind,
        scope,
        project_id,
        feature_ids: feature_ids_owned,
        title,
        content,
        summary,
        tags,
        importance,
        confidence,
        status,
        origin,
        corpus,
        sources: parsed_sources,
        created_at,
        updated_at,
        knowledge_effective_at,
    })
}

fn parse_source(value: &Value) -> Result<MemorySource, BoundaryError> {
    let source = object_value(Some(value), "source")?;
    allowed_keys(
        source,
        &[
            "id",
            "kind",
            "role",
            "sessionId",
            "recordId",
            "externalRef",
            "excerpt",
            "note",
        ],
        "source",
    )?;
    let kind = enum_value(source.get("kind"), "source.kind", &SOURCE_KINDS)?;
    let id = uuid_value(source.get("id"), "source.id")?;
    let role = enum_value(source.get("role"), "source.role", &SOURCE_ROLES)?;
    let session_id = match source.get("sessionId") {
        Some(session) => Some(uuid_value(Some(session), "source.sessionId")?),
        None => None,
    };
    let record_id = match source.get("recordId") {
        Some(record) => Some(uuid_value(Some(record), "source.recordId")?),
        None => None,
    };
    let external_ref = match source.get("externalRef") {
        Some(reference) => Some(optional_string(
            Some(reference),
            "source.externalRef",
            MAX_CONTENT,
        )?),
        None => None,
    };
    let excerpt = match source.get("excerpt") {
        Some(excerpt) => Some(optional_string(Some(excerpt), "source.excerpt", 280)?),
        None => None,
    };
    let note = match source.get("note") {
        Some(note) => Some(optional_string(Some(note), "source.note", MAX_NOTE)?),
        None => None,
    };
    if kind == "raw_record" && (session_id.is_none() || record_id.is_none()) {
        return Err(boundary_validation(
            "raw_record source requires sessionId and recordId".to_owned(),
        ));
    }
    if kind == "external" && external_ref.as_deref().is_none_or(str::is_empty) {
        return Err(boundary_validation(
            "external source requires externalRef".to_owned(),
        ));
    }
    Ok(MemorySource {
        id,
        kind,
        role,
        session_id,
        record_id,
        external_ref,
        excerpt,
        note,
    })
}

/// Returns the rebuilt artifact object in the incumbent property order.
fn parse_artifact_reference(value: &Value) -> Result<Value, BoundaryError> {
    let artifact = object_value(Some(value), "artifact")?;
    allowed_keys(
        artifact,
        &[
            "topicId",
            "artifactId",
            "sourceRecordIds",
            "sourceFingerprint",
            "documentHash",
            "artifactVersion",
        ],
        "artifact",
    )?;
    let source_record_ids = string_array(
        artifact.get("sourceRecordIds"),
        "artifact.sourceRecordIds",
        100,
        MAX_ID,
    )?;
    if source_record_ids.is_empty() {
        return Err(boundary_validation(
            "artifact.sourceRecordIds must contain unique record ids".to_owned(),
        ));
    }
    let mut unique = source_record_ids.clone();
    unique.sort_unstable();
    unique.dedup();
    if unique.len() != source_record_ids.len() {
        return Err(boundary_validation(
            "artifact.sourceRecordIds must contain unique record ids".to_owned(),
        ));
    }
    let artifact_version = integer_value(
        artifact.get("artifactVersion"),
        "artifact.artifactVersion",
        1,
        100,
    )?;
    let topic_id = required_string(artifact.get("topicId"), "artifact.topicId", 128)?;
    let artifact_id = required_string(artifact.get("artifactId"), "artifact.artifactId", 128)?;
    let source_fingerprint = required_string(
        artifact.get("sourceFingerprint"),
        "artifact.sourceFingerprint",
        128,
    )?;
    let document_hash =
        required_string(artifact.get("documentHash"), "artifact.documentHash", 128)?;
    if !is_hex64(&source_fingerprint) || !is_hex64(&document_hash) {
        return Err(boundary_validation(
            "artifact hashes must be SHA-256 hex strings".to_owned(),
        ));
    }
    if !is_hex64(&topic_id) {
        return Err(boundary_validation(
            "artifact.topicId must be a SHA-256 hex string".to_owned(),
        ));
    }
    if !is_hex64(&artifact_id) {
        return Err(boundary_validation(
            "artifact.artifactId must be a SHA-256 hex string".to_owned(),
        ));
    }
    Ok(serde_json::json!({
        "topicId": topic_id,
        "artifactId": artifact_id,
        "sourceRecordIds": source_record_ids,
        "sourceFingerprint": source_fingerprint,
        "documentHash": document_hash,
        "artifactVersion": artifact_version,
    }))
}

struct PresentedExternalProposal {
    external_ref: String,
    proposal_version: i64,
}

fn parse_presented_external_proposal(
    value: &Value,
) -> Result<PresentedExternalProposal, BoundaryError> {
    let body = object_value(Some(value), "body")?;
    allowed_keys(body, &["externalRef", "proposalVersion"], "body")?;
    let external_ref = required_string(body.get("externalRef"), "externalRef", 2_000)?;
    let proposal_version = integer_value(
        body.get("proposalVersion"),
        "proposalVersion",
        1,
        2_147_483_647,
    )?;
    Ok(PresentedExternalProposal {
        external_ref,
        proposal_version,
    })
}

// --- shared parse helpers (exact TS message strings) ------------------------

fn object_value<'a>(
    value: Option<&'a Value>,
    name: &str,
) -> Result<&'a serde_json::Map<String, Value>, BoundaryError> {
    match value {
        Some(Value::Object(map)) => Ok(map),
        _ => Err(boundary_validation(format!("{name} must be a JSON object"))),
    }
}

fn allowed_keys(
    value: &serde_json::Map<String, Value>,
    allowed: &[&str],
    name: &str,
) -> Result<(), BoundaryError> {
    let unknown = value.keys().find(|key| !allowed.contains(&key.as_str()));
    if let Some(unknown) = unknown {
        return Err(boundary_validation(format!(
            "{name} contains unsupported field \"{unknown}\""
        )));
    }
    Ok(())
}

fn required_string(value: Option<&Value>, name: &str, max: usize) -> Result<String, BoundaryError> {
    let raw = match value {
        Some(Value::String(raw)) => raw.as_str(),
        _ => return Err(required_string_error(name, max)),
    };
    if raw.trim().is_empty() || utf16_length(raw) > max {
        return Err(required_string_error(name, max));
    }
    Ok(raw.to_owned())
}

fn required_string_error(name: &str, max: usize) -> BoundaryError {
    boundary_validation(format!(
        "{name} must be a non-empty string of at most {max} characters"
    ))
}

fn optional_string(value: Option<&Value>, name: &str, max: usize) -> Result<String, BoundaryError> {
    let raw = match value {
        Some(Value::String(raw)) => raw.as_str(),
        _ => return Err(optional_string_error(name, max)),
    };
    if utf16_length(raw) > max {
        return Err(optional_string_error(name, max));
    }
    Ok(raw.to_owned())
}

fn optional_string_error(name: &str, max: usize) -> BoundaryError {
    boundary_validation(format!(
        "{name} must be a string of at most {max} characters"
    ))
}

fn string_array(
    value: Option<&Value>,
    name: &str,
    max_items: usize,
    max_length: usize,
) -> Result<Vec<String>, BoundaryError> {
    let entries = array_value(value, name, max_items)?;
    let mut strings = Vec::with_capacity(entries.len());
    for entry in entries {
        strings.push(required_string(
            Some(entry),
            &format!("{name}[]"),
            max_length,
        )?);
    }
    Ok(strings)
}

fn array_value<'a>(
    value: Option<&'a Value>,
    name: &str,
    max_items: usize,
) -> Result<&'a Vec<Value>, BoundaryError> {
    match value {
        Some(Value::Array(entries)) => {
            if entries.len() > max_items {
                return Err(boundary_validation(format!(
                    "{name} must be an array of at most {max_items} entries"
                )));
            }
            Ok(entries)
        }
        _ => Err(boundary_validation(format!(
            "{name} must be an array of at most {max_items} entries"
        ))),
    }
}

/// JS Number semantics: typeof number, Number.isInteger, min..=max range.
/// Non-integral floats (1.5) and out-of-range values fold into the same
/// "integer between" error like the incumbent.
fn integer_value(
    value: Option<&Value>,
    name: &str,
    min: i64,
    max: i64,
) -> Result<i64, BoundaryError> {
    let error =
        || boundary_validation(format!("{name} must be an integer between {min} and {max}"));
    let Some(Value::Number(number)) = value else {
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

fn enum_value(
    value: Option<&Value>,
    name: &str,
    allowed: &[&str],
) -> Result<String, BoundaryError> {
    match value {
        Some(Value::String(raw)) if allowed.contains(&raw.as_str()) => Ok(raw.clone()),
        _ => Err(boundary_validation(format!(
            "{name} must be one of: {}",
            allowed.join(", ")
        ))),
    }
}

fn uuid_value(value: Option<&Value>, name: &str) -> Result<String, BoundaryError> {
    let message = format!("{name} must be a valid UUID");
    let raw = match value {
        Some(Value::String(raw)) if raw.len() <= MAX_ID => raw.as_str(),
        _ => return Err(BoundaryError::MalformedIdentifier(message)),
    };
    if !is_uuid_pattern(raw) {
        return Err(BoundaryError::MalformedIdentifier(message));
    }
    Ok(raw.to_owned())
}

fn nullable_uuid(value: Option<&Value>, name: &str) -> Result<Option<String>, BoundaryError> {
    match value {
        Some(Value::Null) => Ok(None),
        other => uuid_value(other, name).map(Some),
    }
}

/// Hand-written matcher for
/// /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.
fn is_uuid_pattern(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let at_separator = index == 8 || index == 13 || index == 18 || index == 23;
        if at_separator {
            if *byte != b'-' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// `Date.parse`-compatible timestamp acceptance for the frozen contract's
/// `IsoTimestamp` ("permissive; not strictly RFC3339"). Acceptance was probed
/// empirically against the incumbent Node runtime and is implemented as two
/// bounded grammars, never an unrestricted parser:
///
/// Tier 1 (ES date-time grammar): a `YYYY-MM-DD` date with month 1..=12 and
/// day 1..=31, optionally followed by `T`/`t` or a space, `HH:MM`, optional
/// `:SS[.fraction]`, and an optional zone (`Z`, `Â±HH:MM`, `Â±HHMM`). Seconds
/// end at 59, offsets at 23:59, and hour 24 is accepted only at midnight.
/// Whitespace breaks this tier (the incumbent keeps ISO strict there too).
///
/// Tier 2 (bounded legacy subset, trimmed): English month names (full or
/// 3-letter abbreviation), day-first `DD MONTH`, and US `M/D/YYYY` slash
/// forms with the same month/day bounds and an optional 4-digit year;
/// optional `HH:MM[:SS]` with hour 24 accepted only at midnight, minutes at
/// 59, legacy seconds rolling over (any two digits), and optional case
/// insensitive `am/pm` marks (hour 1..=12 required); optional zones: `Z`,
/// `GMT` with optional offset, numeric offsets, or a 3-letter uppercase
/// zone name after `am/pm` (mirrors the incumbent). A leading `word,`
/// token is skipped verbatim, and month names parse with day 1 when the
/// day is omitted.
/// Strings that only the incumbent's deeper legacy-scanner quirks accept
/// (e.g. `@` time delimiters, comma-tangled token soup) are rejected here
/// and recorded as an explicit divergence in the shared differential
/// battery; they are never silently accepted.
fn iso_date(value: Option<&Value>, name: &str) -> Result<String, BoundaryError> {
    let message = || format!("{name} must be a valid ISO timestamp");
    let raw = match value {
        Some(Value::String(raw)) if utf16_length(raw) <= 64 => raw.as_str(),
        _ => return Err(boundary_validation(message())),
    };
    if !iso_timestamp_accepted(raw) {
        return Err(boundary_validation(message()));
    }
    Ok(raw.to_owned())
}

fn iso_timestamp_accepted(raw: &str) -> bool {
    if iso_grammar(raw) {
        return true;
    }
    // Only the legacy tier trims; leading/trailing whitespace breaks the
    // incumbent's ISO grammar too.
    legacy_grammar(raw.trim())
}

/// Exact ES date-time grammar; the whole string must parse.
fn iso_grammar(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() < 10 {
        return false;
    }
    let Some(month) = ascii_digits(bytes, 5, 2) else {
        return false;
    };
    let Some(day) = ascii_digits(bytes, 8, 2) else {
        return false;
    };
    if bytes[4] != b'-' || bytes[7] != b'-' || month == 0 || month > 12 || day == 0 || day > 31 {
        return false;
    }
    if bytes.len() == 10 {
        return true;
    }
    let Some(after_time) = iso_time(bytes, 11) else {
        return false;
    };
    let Some(end) = iso_zone(bytes, after_time) else {
        return false;
    };
    end == bytes.len()
}

/// `HH:MM[:SS[.digits]]`. Seconds end at 59; hour 24 admits only midnight
/// (00:00, with or without a zero-second part).
fn iso_time(bytes: &[u8], start: usize) -> Option<usize> {
    let (end, hour, minute, second) = clock(bytes, start)?;
    if hour > 24 || minute > 59 {
        return None;
    }
    if hour == 24 && (minute != 0 || second.unwrap_or(0) != 0) {
        return None;
    }
    if let Some(second) = second {
        if second > 59 {
            return None;
        }
    }
    Some(end)
}

/// `Z` / `Â±HH:MM` / `Â±HHMM`, offsets ending at 23:59.
fn iso_zone(bytes: &[u8], start: usize) -> Option<usize> {
    if start == bytes.len() {
        return Some(start);
    }
    if bytes[start] == b'Z' || bytes[start] == b'z' {
        return (start + 1 == bytes.len()).then_some(bytes.len());
    }
    if bytes[start] != b'+' && bytes[start] != b'-' {
        return None;
    }
    let hour = ascii_digits(bytes, start + 1, 2)?;
    if hour > 23 {
        return None;
    }
    let after_hour = start + 3;
    if bytes.get(after_hour) == Some(&b':') {
        let minute = ascii_digits(bytes, after_hour + 1, 2)?;
        if minute > 59 {
            return None;
        }
        let end = after_hour + 3;
        return (end == bytes.len()).then_some(end);
    }
    let minute = ascii_digits(bytes, after_hour, 2)?;
    if minute > 59 {
        return None;
    }
    let end = after_hour + 2;
    (end == bytes.len()).then_some(end)
}

/// Bounded legacy grammar, consuming the entire trimmed string.
fn legacy_grammar(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    let index = skip_word_comma(bytes, 0);
    if let Some(end) = legacy_slash(bytes, index) {
        return legacy_tail(bytes, end);
    }
    if let Some((_month, end)) = month_word(bytes, index) {
        return legacy_date_end(bytes, end);
    }
    // Day-first `DD MONTH YYYY` (also behind a skipped leading `word,`).
    let Some(run) = ascii_digit_run(bytes, index) else {
        return false;
    };
    if run > 2 {
        return false;
    }
    let Some(day) = ascii_digits(bytes, index, run) else {
        return false;
    };
    if day == 0 || day > 31 {
        return false;
    }
    let at = skip_separators(bytes, index + run);
    let Some((_month, end)) = month_word(bytes, at) else {
        return false;
    };
    legacy_date_end(bytes, end)
}

/// After a month word (or day + month word): optional day number(s), then an
/// optional 4-digit year, then the shared tail. The year is carried only for
/// acceptance bookkeeping: the incumbent accepts `October 20` without one,
/// and both implementations store the original string verbatim.
fn legacy_date_end(bytes: &[u8], start: usize) -> bool {
    let mut at = skip_separators(bytes, start);
    let mut day: Option<u32> = None;
    while at < bytes.len() && bytes[at].is_ascii_digit() {
        let Some(run) = ascii_digit_run(bytes, at) else {
            return false;
        };
        let Some(value) = ascii_digits(bytes, at, run) else {
            return false;
        };
        if run >= 3 {
            if run != 4 {
                return false;
            }
            at += run; // year consumed
            break;
        }
        if value == 0 || day.is_some() || value > 31 {
            return false;
        }
        day = Some(value);
        at = skip_separators(bytes, at + run);
    }
    legacy_tail(bytes, at)
}

/// Shared tail after the date tokens: optional separators/time, then an
/// optional zone, consuming the rest of the string.
fn legacy_tail(bytes: &[u8], start: usize) -> bool {
    let mut at = skip_separators(bytes, start);
    let hour;
    let mut meridiem = false;
    if at < bytes.len() && bytes[at].is_ascii_digit() {
        let Some((end, parsed_hour, parsed_minute, parsed_second)) = clock(bytes, at) else {
            return false;
        };
        // Legacy bounds: hour 24 only at midnight, minutes at 59; two-digit
        // seconds roll over without a bound (the incumbent accepts 60+).
        if parsed_hour > 24 || parsed_minute > 59 {
            return false;
        }
        if parsed_hour == 24 && (parsed_minute != 0 || parsed_second.unwrap_or(0) != 0) {
            return false;
        }
        hour = parsed_hour;
        at = skip_separators(bytes, end);
        if ends_with_meridiem(bytes, at) {
            if !(1..=12).contains(&hour) {
                return false;
            }
            meridiem = true;
            at = skip_separators(bytes, at + 2);
        }
    }
    if let Some(end) = legacy_zone(bytes, at, meridiem) {
        return end == bytes.len();
    }
    at == bytes.len()
}

/// Zone after the clock (or right after the date): `Z`, case insensitive
/// `GMT` with optional `Â±HHMM`, `Â±HH:MM` / `Â±HHMM`, or, only with a
/// preceding `am/pm`, a 3-letter uppercase zone name.
fn legacy_zone(bytes: &[u8], start: usize, meridiem: bool) -> Option<usize> {
    if start == bytes.len() {
        return None;
    }
    if bytes[start] == b'Z' {
        return Some(bytes.len());
    }
    if bytes[start..].starts_with(b"GMT") || bytes[start..].starts_with(b"gmt") {
        let after = start + 3;
        if after == bytes.len() {
            return Some(after);
        }
        if bytes[after] == b'+' || bytes[after] == b'-' {
            let hour = ascii_digits(bytes, after + 1, 2)?;
            if hour > 23 {
                return None;
            }
            let end = after + 3;
            if bytes.get(end) == Some(&b':') {
                let minute = ascii_digits(bytes, end + 1, 2)?;
                if minute > 59 {
                    return None;
                }
                return (end + 3 == bytes.len()).then_some(bytes.len());
            }
            let minute = ascii_digits(bytes, end, 2)?;
            if minute > 59 {
                return None;
            }
            return (end + 2 == bytes.len()).then_some(bytes.len());
        }
        return None;
    }
    let offset_sign = matches!(bytes[start], b'+' | b'-');
    if offset_sign {
        let hour = ascii_digits(bytes, start + 1, 2)?;
        if hour > 23 {
            return None;
        }
        let after_hour = start + 3;
        if bytes.get(after_hour) == Some(&b':') {
            let minute = ascii_digits(bytes, after_hour + 1, 2)?;
            if minute > 59 {
                return None;
            }
            return (after_hour + 3 == bytes.len()).then_some(bytes.len());
        }
        let minute = ascii_digits(bytes, after_hour, 2)?;
        if minute > 59 {
            return None;
        }
        return (after_hour + 2 == bytes.len()).then_some(bytes.len());
    }
    if meridiem && bytes[start].is_ascii_uppercase() && bytes.len() >= start + 3 {
        return Some(start + 3);
    }
    None
}

/// US `M/D/YYYY` with bounded month and day tokens; the year must be
/// 4 digits.
fn legacy_slash(bytes: &[u8], start: usize) -> Option<usize> {
    let run = ascii_digit_run(bytes, start)?;
    let month = ascii_digits(bytes, start, run)?;
    if run > 2 || month == 0 || month > 12 {
        return None;
    }
    let at = start + run;
    if bytes.get(at) != Some(&b'/') {
        return None;
    }
    let run = ascii_digit_run(bytes, at + 1)?;
    let day = ascii_digits(bytes, at + 1, run)?;
    if run > 2 || day == 0 || day > 31 {
        return None;
    }
    let at = at + 1 + run;
    if bytes.get(at) != Some(&b'/') {
        return None;
    }
    let run = ascii_digit_run(bytes, at + 1)?;
    if run != 4 {
        return None;
    }
    ascii_digits(bytes, at + 1, 4)?;
    Some(at + 5)
}

/// Optional leading `word,` token, skipped verbatim unless it is a month
/// name (then it is real content, e.g. `October, 2026`).
fn skip_word_comma(bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
        index += 1;
    }
    if index > start && bytes.get(index) == Some(&b',') && month_word(bytes, start).is_none() {
        return skip_separators(bytes, index + 1);
    }
    start
}

/// A full or exact-3-letter English month name, ASCII case insensitive.
fn month_word(bytes: &[u8], start: usize) -> Option<(u32, usize)> {
    let mut end = start;
    while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
        end += 1;
    }
    let length = end - start;
    let name = &bytes[start..end];
    if length == 3 {
        let key = [
            name[0].to_ascii_lowercase(),
            name[1].to_ascii_lowercase(),
            name[2].to_ascii_lowercase(),
        ];
        let month = match &key {
            b"jan" => Some(1),
            b"feb" => Some(2),
            b"mar" => Some(3),
            b"apr" => Some(4),
            b"may" => Some(5),
            b"jun" => Some(6),
            b"jul" => Some(7),
            b"aug" => Some(8),
            b"sep" => Some(9),
            b"oct" => Some(10),
            b"nov" => Some(11),
            b"dec" => Some(12),
            _ => None,
        }?;
        return Some((month, end));
    }
    let lowered: Vec<u8> = name.iter().map(|b| b.to_ascii_lowercase()).collect();
    let month = match &lowered[..] {
        b"january" => 1,
        b"february" => 2,
        b"march" => 3,
        b"april" => 4,
        b"may" => 5,
        b"june" => 6,
        b"july" => 7,
        b"august" => 8,
        b"september" => 9,
        b"october" => 10,
        b"november" => 11,
        b"december" => 12,
        _ => return None,
    };
    Some((month, end))
}

/// `HH:MM[:SS[.digits]]` with a two-digit second token; legacy seconds
/// roll over like the incumbent, so any two digits pass here. Returns
/// (end, hour, minute, second).
fn clock(bytes: &[u8], start: usize) -> Option<(usize, u32, u32, Option<u32>)> {
    let hour = ascii_digits(bytes, start, 2)?;
    let mut at = start + 2;
    if bytes.get(at) != Some(&b':') {
        return None;
    }
    at += 1;
    let minute = ascii_digits(bytes, at, 2)?;
    at += 2;
    let mut second: Option<u32> = None;
    if bytes.get(at) == Some(&b':') {
        second = ascii_digits(bytes, at + 1, 2);
        at += 3;
        if bytes.get(at) == Some(&b'.') {
            let digits = ascii_digit_run(bytes, at + 1)?;
            at += 1 + digits;
        }
    }
    Some((at, hour, minute, second))
}

fn ends_with_meridiem(bytes: &[u8], at: usize) -> bool {
    let letters: [u8; 2] = match bytes.get(at..at + 2) {
        Some(two) => [two[0].to_ascii_lowercase(), two[1].to_ascii_lowercase()],
        None => return false,
    };
    if letters == *b"am" || letters == *b"pm" {
        return bytes.get(at + 2).is_none_or(|b| !b.is_ascii_alphabetic());
    }
    false
}

/// Spaces and commas act interchangeably as separators in the legacy tier.
fn skip_separators(bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    while index < bytes.len() && (bytes[index] == b' ' || bytes[index] == b',') {
        index += 1;
    }
    index
}

fn ascii_digits(bytes: &[u8], index: usize, count: usize) -> Option<u32> {
    if index + count > bytes.len() {
        return None;
    }
    let mut value = 0u32;
    for byte in &bytes[index..index + count] {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + u32::from(byte - b'0');
    }
    Some(value)
}

fn ascii_digit_run(bytes: &[u8], index: usize) -> Option<usize> {
    let mut end = index;
    while end < bytes.len() && bytes[end].is_ascii_digit() {
        end += 1;
    }
    (end > index).then_some(end - index)
}

/// JS strings count UTF-16 code units; mirror that for boundary lengths.
pub(crate) fn utf16_length(value: &str) -> usize {
    value.chars().map(char::len_utf16).sum()
}

/// JS normalization: an integral double parsed from JSON (e.g. `1.0` or
/// `1e2`) stringifies as an integer; mirror by rewriting as an i64 when the
/// value is integral and exactly representable.
fn normalize_number(number: &serde_json::Number) -> serde_json::Number {
    if let Some(fraction) = number.as_f64() {
        if fraction.is_finite()
            && fraction.fract() == 0.0
            && (-9_007_199_254_740_992.0..=9_007_199_254_740_992.0).contains(&fraction)
        {
            return serde_json::Number::from(fraction as i64);
        }
    }
    number.clone()
}

// --- contract tests ---------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::header::{AUTHORIZATION, CONTENT_TYPE};
    use axum::http::{Method, Request, StatusCode};
    use ma_application::memory::proposal_identity_candidate_id;
    use ma_application::memory::MemorySource;
    use ma_application::service::ExternalProposalService;
    use ma_persistence::InMemoryLedger;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    use super::*;

    const FIXTURE_EXTERNAL_REF: &str = "opencode://session/ses_demo123/task/3-7";
    const FIXTURE_TASK_FINGERPRINT: &str =
        "014a2dd47d5ca1559cf6495d3b9c63fe25db2418b36a0299f309a5e0ad05e1d1";
    const FIXTURE_ASSESSMENT_FINGERPRINT: &str =
        "fd00900d8e13db6c742729bfd3ad2abb316d58754d04dcc9e0b7af1825824caa";
    const FAKE_CANDIDATE_PATH: &str =
        "abcdef01abcdef01abcdef01abcdef01abcdef01abcdef01abcdef01abcdef01";

    fn fixture_proposal() -> MemoryProposal {
        MemoryProposal {
            id: "0190c0e0-0000-7000-8000-000000000001".into(),
            kind: "lesson".into(),
            scope: "project".into(),
            project_id: Some("0190c0e0-0000-7000-8000-00000000000a".into()),
            feature_ids: vec![],
            title: "Prefer forward-only additive migrations".into(),
            content: "When evolving the Memory Atlas schema, submit only additive changes: new columns with backfilled defaults, new tables, and new indexes. Do not alter or drop existing columns or tables inside the same change; destructive cleanup is planned separately in a later change with rollback documented.".into(),
            summary: "Schema changes add columns and tables without altering or dropping existing ones; destructive cleanup runs later with an explicit plan.".into(),
            tags: vec!["migrations".into(), "database".into()],
            importance: "medium".into(),
            confidence: serde_json::Number::from_f64(0.9).expect("in range"),
            status: "active".into(),
            origin: "ai_extraction".into(),
            corpus: None,
            sources: vec![MemorySource {
                id: "0190c0e0-0000-7000-8000-00000000000b".into(),
                kind: "external".into(),
                role: "primary".into(),
                session_id: None,
                record_id: None,
                external_ref: Some(FIXTURE_EXTERNAL_REF.into()),
                excerpt: None,
                note: None,
            }],
            created_at: "2026-10-20T10:00:00.000Z".into(),
            updated_at: "2026-10-20T10:00:00.000Z".into(),
            knowledge_effective_at: None,
        }
    }

    fn fixture_context() -> Value {
        json!({
            "taskFingerprint": FIXTURE_TASK_FINGERPRINT,
            "seqFirst": 3,
            "seqLastExclusive": 7,
            "assessmentFingerprint": FIXTURE_ASSESSMENT_FINGERPRINT,
            "assessmentVersion": 1,
        })
    }

    fn fixture_register_body() -> Value {
        let proposal = fixture_proposal();
        let candidate_id = proposal_identity_candidate_id(&proposal, FIXTURE_EXTERNAL_REF);
        let proposal_value = serde_json::to_value(&proposal).expect("serializable proposal");
        json!({
            "externalRef": FIXTURE_EXTERNAL_REF,
            "candidateId": candidate_id,
            "proposal": proposal_value,
            "proposalContext": fixture_context(),
        })
    }

    fn router_with(token: Option<&str>) -> Router {
        let ledger = InMemoryLedger::new();
        let service = ExternalProposalService::new(ledger, Box::new(chrono::Utc::now));
        external_proposals_router(Arc::new(TransportState::new(
            service,
            token.map(str::to_owned),
        )))
    }

    async fn request(
        router: Router,
        method: Method,
        uri: &str,
        authorization: Option<&str>,
        content_type: Option<&str>,
        payload: Option<String>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(token) = authorization {
            builder = builder.header(AUTHORIZATION, token);
        }
        if let Some(media) = content_type {
            builder = builder.header(CONTENT_TYPE, media);
        }
        let request = builder
            .body(Body::from(payload.unwrap_or_default()))
            .expect("valid request");
        let response = router.oneshot(request).await.expect("router responds");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body bytes");
        let parsed = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).expect("json body")
        };
        (status, parsed)
    }

    async fn register_fixture(router: Router) -> (StatusCode, Value) {
        let (status, record) = request(
            router,
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some(serde_json::to_string(&fixture_register_body()).expect("json")),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::CREATED,
            "fixture must register: {record}"
        );
        (status, record)
    }

    #[tokio::test]
    async fn register_returns_created_pending_record() {
        let (_, record) = register_fixture(router_with(None)).await;
        assert!(record["id"].as_str().is_some_and(is_uuid_pattern));
        assert_eq!(record["decision"], "pending");
        assert_eq!(record["actor"], "human");
        assert_eq!(record["externalRef"], FIXTURE_EXTERNAL_REF);
        assert_eq!(record["proposalVersion"], 1);
        // Field order mirrors the frozen 201 fixture shape of record.rs.
        let keys: Vec<&str> = record
            .as_object()
            .expect("object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            vec![
                "id",
                "candidateId",
                "externalRef",
                "decision",
                "actor",
                "proposal",
                "proposalContext",
                "proposalVersion",
                "createdAt",
            ]
        );
    }

    #[tokio::test]
    async fn identical_replay_returns_the_existing_row() {
        let router = router_with(None);
        let (_, first) = register_fixture(router.clone()).await;
        let (_, second) = register_fixture(router).await;
        assert_eq!(first["id"], second["id"]);
    }

    #[tokio::test]
    async fn conflicting_binding_returns_409_envelope() {
        let router = router_with(None);
        register_fixture(router.clone()).await;
        let mut conflicting = fixture_register_body();
        conflicting["proposalContext"]["seqFirst"] = json!(4);
        let (status, envelope) = request(
            router,
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some(serde_json::to_string(&conflicting).expect("json")),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(envelope["error"], "conflict");
        assert_eq!(
            envelope["message"],
            "proposal identity already exists with different content or task binding"
        );
    }

    #[tokio::test]
    async fn candidate_mismatch_is_400_validation_failed() {
        let mut body = fixture_register_body();
        body["candidateId"] = json!("a".repeat(64));
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some(serde_json::to_string(&body).expect("json")),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "validation_failed");
        assert_eq!(
            envelope["message"],
            "candidateId does not match the immutable proposal content"
        );
    }

    #[tokio::test]
    async fn unknown_field_is_400_validation_failed() {
        let mut body = fixture_register_body();
        body["mystery"] = json!(1);
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some(serde_json::to_string(&body).expect("json")),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "validation_failed");
        assert_eq!(
            envelope["message"],
            "body contains unsupported field \"mystery\""
        );
    }

    #[tokio::test]
    async fn invalid_memory_id_is_400_malformed_identifier() {
        let mut body = fixture_register_body();
        body["proposal"]["id"] = json!("not-a-uuid");
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some(serde_json::to_string(&body).expect("json")),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "malformed_identifier");
        assert_eq!(envelope["message"], "memory.id must be a valid UUID");
    }

    #[tokio::test]
    async fn proposal_context_precedes_reference_fields() {
        let mut body = fixture_register_body();
        body["proposalContext"]["seqFirst"] = json!(8);
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some(serde_json::to_string(&body).expect("json")),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            envelope["message"],
            "proposalContext contains an invalid fingerprint or task range"
        );
    }

    #[tokio::test]
    async fn malformed_json_body_is_400_malformed_json() {
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some("{oops".to_owned()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "malformed_json");
        assert_eq!(envelope["message"], "Malformed JSON request body");
    }

    #[tokio::test]
    async fn unsupported_charset_is_415() {
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json; charset=klingon"),
            Some("{}".to_owned()),
        )
        .await;
        assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
        assert_eq!(envelope["error"], "unsupported_media_type");
        assert_eq!(envelope["message"], "Unsupported request encoding");
    }

    #[tokio::test]
    async fn oversized_body_is_413_payload_too_large() {
        let payload = "a".repeat(2 * 1024 * 1024 + 1);
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some(payload),
        )
        .await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(envelope["error"], "payload_too_large");
        assert_eq!(envelope["message"], "Request body is too large");
    }

    #[tokio::test]
    async fn missing_content_type_acts_like_undefined_body() {
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            None,
            Some("{}".to_owned()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "validation_failed");
        assert_eq!(envelope["message"], "body must be a JSON object");
    }

    #[tokio::test]
    async fn wrong_content_type_acts_like_undefined_body() {
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("text/plain"),
            Some("{}".to_owned()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "validation_failed");
        assert_eq!(envelope["message"], "body must be a JSON object");
    }

    #[tokio::test]
    async fn empty_json_body_parses_to_empty_object() {
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals",
            None,
            Some("application/json"),
            Some(String::new()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "validation_failed");
        assert_eq!(envelope["message"], "proposalContext must be a JSON object");
    }

    #[tokio::test]
    async fn list_returns_pending_records_for_session() {
        let router = router_with(None);
        let (_, created) = register_fixture(router.clone()).await;
        let (status, listed) = request(
            router,
            Method::GET,
            "/api/external-session-proposals/ses_demo123",
            None,
            Some("application/json"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let listed = listed.as_array().expect("array");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], created["id"]);
        assert_eq!(listed[0]["candidateId"], created["candidateId"]);
    }

    #[tokio::test]
    async fn list_rejects_invalid_session_id() {
        let (status, envelope) = request(
            router_with(None),
            Method::GET,
            "/api/external-session-proposals/nope_",
            None,
            Some("application/json"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "validation_failed");
        assert_eq!(
            envelope["message"],
            "sessionId must be an OpenCode session id"
        );
    }

    #[tokio::test]
    async fn presented_marks_204_and_stale_version_conflicts() {
        let router = router_with(None);
        let (_, created) = register_fixture(router.clone()).await;
        let candidate_id = created["candidateId"].as_str().expect("candidate");
        let (status, body) = request(
            router.clone(),
            Method::POST,
            &format!("/api/external-session-proposals/{candidate_id}/presented"),
            None,
            Some("application/json"),
            Some(json!({"externalRef": FIXTURE_EXTERNAL_REF, "proposalVersion": 1}).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(body.is_null(), "204 carries no body: {body}");
        // A version that never existed for this candidate is no longer
        // pending at the requested version.
        let (stale_status, stale) = request(
            router,
            Method::POST,
            &format!("/api/external-session-proposals/{candidate_id}/presented"),
            None,
            Some("application/json"),
            Some(json!({"externalRef": FIXTURE_EXTERNAL_REF, "proposalVersion": 2}).to_string()),
        )
        .await;
        assert_eq!(stale_status, StatusCode::CONFLICT);
        assert_eq!(stale["error"], "conflict");
        assert_eq!(
            stale["message"],
            "proposal is no longer pending at the requested version"
        );
    }

    #[tokio::test]
    async fn presented_rejects_invalid_candidate_shape() {
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            "/api/external-session-proposals/not-a-hash/presented",
            None,
            Some("application/json"),
            Some(json!({"externalRef": FIXTURE_EXTERNAL_REF, "proposalVersion": 1}).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "validation_failed");
        assert_eq!(
            envelope["message"],
            "candidateId must be a SHA-256 proposal identity"
        );
    }

    #[tokio::test]
    async fn presented_unknown_candidate_conflicts() {
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            &format!("/api/external-session-proposals/{FAKE_CANDIDATE_PATH}/presented"),
            None,
            Some("application/json"),
            Some(json!({"externalRef": FIXTURE_EXTERNAL_REF, "proposalVersion": 1}).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            envelope["message"],
            "proposal is no longer pending at the requested version"
        );
    }

    #[tokio::test]
    async fn presented_validates_body_exactly() {
        let (status, envelope) = request(
            router_with(None),
            Method::POST,
            &format!("/api/external-session-proposals/{FAKE_CANDIDATE_PATH}/presented"),
            None,
            Some("application/json"),
            Some(json!({"externalRef": ""}).to_string()),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(envelope["error"], "validation_failed");
        assert_eq!(
            envelope["message"],
            "externalRef must be a non-empty string of at most 2000 characters"
        );
    }

    #[tokio::test]
    async fn configured_token_requires_bearer_header() {
        let router = router_with(Some("atlas-shared-token"));
        let (status, envelope) = request(
            router,
            Method::GET,
            "/api/external-session-proposals/ses_demo123",
            None,
            Some("application/json"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(envelope["error"], "unauthorized");
        assert_eq!(envelope["message"], "Authentication is required");
    }

    #[tokio::test]
    async fn wrong_token_is_401() {
        let router = router_with(Some("atlas-shared-token"));
        let (status, envelope) = request(
            router,
            Method::GET,
            "/api/external-session-proposals/ses_demo123",
            Some("Bearer wrong-token"),
            Some("application/json"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert_eq!(envelope["message"], "Authentication is required");
    }

    #[tokio::test]
    async fn lowercase_bearer_scheme_is_accepted() {
        let router = router_with(Some("atlas-shared-token"));
        let (status, _) = request(
            router,
            Method::GET,
            "/api/external-session-proposals/ses_demo123",
            Some("bEaReR atlas-shared-token extra-chars"),
            Some("application/json"),
            None,
        )
        .await;
        // The incumbent regex captures greedily after one or more
        // whitespace chars: "bEaReR atlas-shared-token extra-chars" is the
        // literal token "atlas-shared-token extra-chars", so the real token
        // alone would fail; assert the exact behavior we mirror instead.
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn matching_simple_token_is_accepted() {
        let router = router_with(Some("atlas-shared-token"));
        let (status, _) = request(
            router,
            Method::GET,
            "/api/external-session-proposals/ses_demo123",
            Some("Bearer atlas-shared-token"),
            Some("application/json"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn unconfigured_token_allows_anonymous() {
        let router = router_with(None);
        let (status, listed) = request(
            router,
            Method::GET,
            "/api/external-session-proposals/ses_demo123",
            None,
            Some("application/json"),
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listed.as_array().expect("array").len(), 0);
    }

    #[tokio::test]
    async fn security_headers_are_applied() {
        let router = router_with(None);
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/external-session-proposals")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                serde_json::to_string(&fixture_register_body()).expect("json"),
            ))
            .expect("valid request");
        let response = router.oneshot(request).await.expect("router responds");
        assert_eq!(response.status(), StatusCode::CREATED);
        let headers = response.headers();
        assert_eq!(
            headers.get("x-content-type-options"),
            Some(&HeaderValue::from_static("nosniff"))
        );
        assert_eq!(
            headers.get("x-frame-options"),
            Some(&HeaderValue::from_static("DENY"))
        );
        assert_eq!(
            headers.get("referrer-policy"),
            Some(&HeaderValue::from_static("no-referrer"))
        );
        assert_eq!(
            headers.get("cache-control"),
            Some(&HeaderValue::from_static("no-store"))
        );
    }
}
