//! Human decision endpoints with atomic settlement (incumbent parity with
//! server/src/api/httpServer.ts + memoryDecisionService.ts +
//! memoryRepository.saveWithDecision):
//!
//!   POST /api/external-session-decisions            (201|400|404|409)
//!   POST /api/sessions/{sessionId}/decisions        (201|400|404|409)
//!   GET  /api/sessions/{sessionId}/decisions        (200|400|404)
//!
//! Settlement guarantee (mirrors the incumbent exactly):
//!
//! ```text
//! BEGIN;
//!   INSERT memory aggregate (memories, memory_sources, tags, features);
//!   UPDATE the existing pending decision row IN PLACE
//!     (same id, decision='approved', memory_id, decided_at)
//!     WHERE id AND decision='pending' AND proposal_version = expected;
//!   exactly one row must advance or the transaction rolls back.
//! COMMIT;
//! ```
//!
//! Rejected/deferred decisions create no canonical memory. Only an explicit
//! human Yes (approved + exact version + byte-equivalent content) persists.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::post;
use axum::Router;
use ma_application::identity::new_uuid7;
use ma_application::memory::{
    json_equivalent, normalize_tag, proposal_identity_candidate_id, MemoryProposal,
};
use serde_json::Value;
use sqlx::{Postgres, Row, Transaction};

use crate::state::ApiState;
use crate::transport::{
    authorized_with_token, boundary_response, error_response, json_response, parse_json_body,
    parse_memory, with_security_headers, BoundaryError,
};

pub fn decisions_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route("/api/external-session-decisions", post(decide_external))
        .route(
            "/api/sessions/{sessionId}/decisions",
            post(decide_archive).get(list_archive),
        )
        .with_state(state)
}

async fn decide_external(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    with_security_headers(handle_decide_external(&state, &headers, &body).await)
}

async fn handle_decide_external(state: &ApiState, headers: &HeaderMap, body: &Bytes) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let input = match parse_external_decision(&value) {
        Ok(input) => input,
        Err(error) => return boundary_response(error),
    };
    match settle_external(&state.pool, state.proposal_ttl_ms, input).await {
        Ok(payload) => json_response(StatusCode::CREATED, &payload),
        Err(error) => error.into_response(),
    }
}

async fn decide_archive(
    State(state): State<Arc<ApiState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    with_security_headers(handle_decide_archive(&state, &session_id, &headers, &body).await)
}

async fn handle_decide_archive(
    state: &ApiState,
    session_id: &str,
    headers: &HeaderMap,
    body: &Bytes,
) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let session_uuid = match parse_uuid_param(session_id, "sessionId") {
        Ok(id) => id,
        Err(error) => return boundary_response(error),
    };
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let input = match parse_archive_decision(&value) {
        Ok(input) => input,
        Err(error) => return boundary_response(error),
    };
    match settle_archive(&state.pool, &session_uuid, input).await {
        Ok(payload) => json_response(StatusCode::CREATED, &payload),
        Err(error) => error.into_response(),
    }
}

async fn list_archive(
    State(state): State<Arc<ApiState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    with_security_headers(handle_list_archive(&state, &session_id, &headers).await)
}

async fn handle_list_archive(state: &ApiState, session_id: &str, headers: &HeaderMap) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let session_uuid = match parse_uuid_param(session_id, "sessionId") {
        Ok(id) => id,
        Err(error) => return boundary_response(error),
    };
    match list_session_decisions(&state.pool, &session_uuid).await {
        Ok(rows) => json_response(StatusCode::OK, &rows),
        Err(error) => error.into_response(),
    }
}

// --- request boundary (mirrors requestValidation.ts + decideExternal) --------

struct ExternalDecisionInput {
    external_ref: String,
    candidate_id: String,
    decision: String,
    note: Option<String>,
    proposal: Option<Value>,
    proposal_version: Option<i64>,
}

struct ArchiveDecisionInput {
    candidate_id: String,
    decision: String,
    note: Option<String>,
    proposal: Option<Value>,
    artifact: Option<Value>,
}

fn parse_external_decision(value: &Value) -> Result<ExternalDecisionInput, BoundaryError> {
    let body = value
        .as_object()
        .ok_or_else(|| BoundaryError::Validation("body must be a JSON object".into()))?;
    let external_ref = body
        .get("externalRef")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !is_bounded_external_ref(external_ref) {
        return Err(BoundaryError::Validation(
            "externalRef must be a bounded OpenCode session reference".into(),
        ));
    }
    let candidate_id = body
        .get("candidateId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    if candidate_id.is_empty() || candidate_id.len() > 64 {
        return Err(BoundaryError::Validation(
            "candidateId must be a non-empty string of at most 64 characters".into(),
        ));
    }
    let decision = parse_decision(body.get("decision"))?;
    // Caller-asserted actor only. Requiring explicit human creates no trusted identity; it stops silently inventing a decider.
    if body.get("actor") != Some(&Value::String("human".into())) {
        return Err(BoundaryError::Validation(
            "actor must be present and equal to human".into(),
        ));
    }
    let note = parse_note(body.get("note"))?;
    let proposal_version = match body.get("proposalVersion") {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => {
            let version = n.as_i64().filter(|v| *v >= 1).ok_or_else(|| {
                BoundaryError::Validation("proposalVersion must be a positive integer".into())
            })?;
            Some(version)
        }
        Some(_) => {
            return Err(BoundaryError::Validation(
                "proposalVersion must be a positive integer".into(),
            ))
        }
    };
    Ok(ExternalDecisionInput {
        external_ref: external_ref.to_owned(),
        candidate_id,
        decision,
        note,
        proposal: body.get("proposal").cloned(),
        proposal_version,
    })
}

fn parse_archive_decision(value: &Value) -> Result<ArchiveDecisionInput, BoundaryError> {
    let body = value
        .as_object()
        .ok_or_else(|| BoundaryError::Validation("body must be a JSON object".into()))?;
    let candidate_id = body
        .get("candidateId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    if candidate_id.is_empty() {
        return Err(BoundaryError::Validation(
            "candidateId must be a non-empty string".into(),
        ));
    }
    if candidate_id.len() > 64 {
        return Err(BoundaryError::Validation(
            "candidateId must be at most 64 characters".into(),
        ));
    }
    let decision = parse_decision(body.get("decision"))?;
    // Caller-asserted actor only. Requiring explicit human creates no trusted identity; it stops silently inventing a decider.
    if body.get("actor") != Some(&Value::String("human".into())) {
        return Err(BoundaryError::Validation(
            "actor must be present and equal to human".into(),
        ));
    }
    let note = parse_note(body.get("note"))?;
    Ok(ArchiveDecisionInput {
        candidate_id,
        decision,
        note,
        proposal: body.get("proposal").cloned(),
        artifact: body.get("artifact").cloned(),
    })
}

fn parse_decision(value: Option<&Value>) -> Result<String, BoundaryError> {
    match value.and_then(Value::as_str) {
        Some("approved") => Ok("approved".into()),
        Some("rejected") => Ok("rejected".into()),
        Some("deferred") => Ok("deferred".into()),
        _ => Err(BoundaryError::Validation(
            "Unknown decision; expected: approved, rejected, deferred".into(),
        )),
    }
}

fn parse_note(value: Option<&Value>) -> Result<Option<String>, BoundaryError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                Ok(None)
            } else if trimmed.len() > 500 {
                Err(BoundaryError::Validation(
                    "note exceeds 500 characters".into(),
                ))
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Some(_) => Err(BoundaryError::Validation("note must be a string".into())),
    }
}

fn is_bounded_external_ref(value: &str) -> bool {
    if value.is_empty() || value.len() > 2000 {
        return false;
    }
    if value.chars().any(char::is_whitespace) {
        return false;
    }
    value.len() >= 9 && value[..9].eq_ignore_ascii_case("opencode:")
}

fn parse_uuid_param(raw: &str, _name: &str) -> Result<String, BoundaryError> {
    if is_uuid_pattern(raw) {
        Ok(raw.to_owned())
    } else {
        Err(BoundaryError::MalformedIdentifier(
            "A supplied identifier is invalid".into(),
        ))
    }
}

fn is_uuid_pattern(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (index, byte) in bytes.iter().enumerate() {
        let hex = byte.is_ascii_hexdigit();
        let dash = *byte == b'-' && matches!(index, 8 | 13 | 18 | 23);
        if !(hex || dash) {
            return false;
        }
    }
    true
}

// --- settlement --------------------------------------------------------------

enum DecisionError {
    Validation(String),
    NotFound(String),
    Conflict(String),
    Db(sqlx::Error),
}

impl DecisionError {
    fn into_response(self) -> Response {
        match self {
            Self::Validation(message) => {
                error_response(StatusCode::BAD_REQUEST, "validation_failed", &message)
            }
            Self::NotFound(message) => error_response(StatusCode::NOT_FOUND, "not_found", &message),
            Self::Conflict(message) => error_response(StatusCode::CONFLICT, "conflict", &message),
            Self::Db(error) => sql_error_response(&error),
        }
    }
}

fn sql_error_response(error: &sqlx::Error) -> Response {
    if let sqlx::Error::Database(db) = error {
        match db.code().as_deref() {
            Some("23505") => {
                return error_response(
                    StatusCode::CONFLICT,
                    "conflict",
                    "The request conflicts with existing data",
                )
            }
            Some("22P02") => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "malformed_identifier",
                    "A supplied identifier is invalid",
                )
            }
            Some("23502") | Some("23503") | Some("23514") => {
                return error_response(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "integrity_violation",
                    "The request violates a data integrity rule",
                )
            }
            _ => {}
        }
        let message = db.message().to_lowercase();
        if message.contains("duplicate key") {
            return error_response(
                StatusCode::CONFLICT,
                "conflict",
                "The request conflicts with existing data",
            );
        }
        if message.contains("invalid input syntax") {
            return error_response(
                StatusCode::BAD_REQUEST,
                "malformed_identifier",
                "A supplied identifier is invalid",
            );
        }
        if message.contains("violates foreign key")
            || message.contains("violates check")
            || message.contains("violates not-null")
        {
            return error_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "integrity_violation",
                "The request violates a data integrity rule",
            );
        }
    }
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "Unexpected failure",
    )
}

/// Settles an external (OpenCode) decision with the incumbent's atomic
/// guarantee: the canonical memory aggregate and the pending-row advancement
/// commit together or roll back together.
///
/// A pending proposal is stale once `now - created_at` exceeds `ttl_ms`
/// (shared TTL policy with the Node incumbent). Staleness is evaluated
/// against the row timestamp at settle time on every settlement route.
fn proposal_stale(
    created_at: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
    ttl_ms: i64,
) -> bool {
    now.signed_duration_since(created_at).num_milliseconds() > ttl_ms
}

/// Transitions one pending row to terminal `expired`, preserving its
/// proposal, context, and audit trail. Returns whether a row transitioned;
/// concurrent double-expiry resolves to `false`, never an error.
async fn expire_pending_row(
    pool: &sqlx::PgPool,
    id: sqlx::types::Uuid,
) -> Result<bool, DecisionError> {
    let result = sqlx::query(
        "UPDATE memory_decisions SET decision = 'expired', decided_at = now() WHERE id = $1 AND decision = 'pending'",
    )
    .bind(id)
    .execute(pool)
    .await
    .map_err(DecisionError::Db)?;
    Ok(result.rows_affected() == 1)
}

async fn settle_external(
    pool: &sqlx::PgPool,
    proposal_ttl_ms: i64,
    input: ExternalDecisionInput,
) -> Result<Value, DecisionError> {
    let rows = sqlx::query(
        "SELECT * FROM memory_decisions WHERE external_ref = $1 ORDER BY created_at DESC, id ASC",
    )
    .bind(&input.external_ref)
    .fetch_all(pool)
    .await
    .map_err(DecisionError::Db)?;
    let prior = rows.iter().find(|row| {
        row.try_get::<String, _>("candidate_id")
            .is_ok_and(|candidate| candidate == input.candidate_id)
            && row
                .try_get::<String, _>("actor")
                .is_ok_and(|actor| actor == "human")
    });

    if let Some(row) = prior {
        let state: String = row.try_get("decision").map_err(DecisionError::Db)?;
        if state == "pending" {
            // Staleness gate (shared TTL policy with the Node incumbent):
            // a pending proposal past its review window can never settle.
            // Expire it first so the audit shows why, then refuse. Expiry
            // never approves and never creates a Memory.
            let created_at: chrono::DateTime<chrono::Utc> =
                row.try_get("created_at").map_err(DecisionError::Db)?;
            if proposal_stale(created_at, chrono::Utc::now(), proposal_ttl_ms) {
                let id: sqlx::types::Uuid = row.try_get("id").map_err(DecisionError::Db)?;
                expire_pending_row(pool, id).await?;
                return Err(DecisionError::Conflict(
                    "proposal expired before a decision was recorded; no approval was granted and no Memory was created".into(),
                ));
            }
        }
        if state != "pending" && state != input.decision {
            return Err(DecisionError::Conflict(format!(
                "candidate already has a {state} decision"
            )));
        }
    }

    if let Some(row) = prior {
        let state: String = row.try_get("decision").map_err(DecisionError::Db)?;
        if state == "pending" {
            let stored_version: Option<i32> =
                row.try_get("proposal_version").map_err(DecisionError::Db)?;
            if input.proposal_version != stored_version.map(i64::from) {
                return Err(DecisionError::Conflict(
                    "the displayed proposal version is no longer pending".into(),
                ));
            }
            if input.decision == "approved" {
                let presented_at: Option<chrono::DateTime<chrono::Utc>> =
                    row.try_get("presented_at").map_err(DecisionError::Db)?;
                if presented_at.is_none() {
                    return Err(DecisionError::Conflict(
                        "the proposal was not presented and no approval was granted".into(),
                    ));
                }
                let stored_proposal: Option<Value> =
                    row.try_get("proposal_json").map_err(DecisionError::Db)?;
                let Some(stored) = stored_proposal else {
                    return Err(DecisionError::Conflict(
                        "the pending proposal could not be verified".into(),
                    ));
                };
                let Some(raw) = input.proposal.clone() else {
                    return Err(DecisionError::Conflict(
                        "the pending proposal could not be verified".into(),
                    ));
                };
                let candidate = prepare_external_proposal(&raw, &input.external_ref)?;
                if !json_equivalent(&stored, &proposal_to_value(&candidate)) {
                    return Err(DecisionError::Conflict(
                        "approval content does not match the displayed proposal version".into(),
                    ));
                }
            } else if input.proposal.is_some() {
                return Err(DecisionError::Validation(format!(
                    "{} decisions must not carry a memory proposal",
                    input.decision
                )));
            }
        }
    }

    if input.decision == "approved" {
        let Some(raw) = input.proposal.clone() else {
            return Err(DecisionError::Validation(
                "approved decisions require the reviewed memory proposal".into(),
            ));
        };
        let proposal = prepare_external_proposal(&raw, &input.external_ref)?;
        if proposal.status != "active"
            || proposal.corpus.as_deref().unwrap_or("canonical") != "canonical"
        {
            return Err(DecisionError::Validation(
                "approved Memory must be active canonical knowledge".into(),
            ));
        }
        if proposal.sources.is_empty()
            || proposal.sources.iter().any(|source| {
                source.kind != "external"
                    || source.external_ref.as_deref() != Some(&input.external_ref)
            })
        {
            return Err(DecisionError::Validation(
                "approved Memory sources must point only to the reviewed OpenCode session".into(),
            ));
        }
        assert_project_scope(pool, &proposal).await?;
        if let Some(row) = prior {
            let state: String = row.try_get("decision").map_err(DecisionError::Db)?;
            if state == "pending" {
                // Advance the existing pending row in place (same id).
            } else {
                let memory_id: Option<String> = row
                    .try_get::<Option<sqlx::types::Uuid>, _>("memory_id")
                    .map(|id| id.map(|id| id.to_string()))
                    .map_err(DecisionError::Db)?;
                let existing = match memory_id {
                    Some(id) => load_memory_proposal(pool, &id).await?,
                    None => None,
                };
                match existing {
                    Some(stored) if memory_equal(&stored, &proposal) => {
                        return decision_response(
                            row,
                            Some(&proposal_to_value(&proposal)),
                            Some(&stored_memory_to_value(&stored)),
                        );
                    }
                    _ => {
                        return Err(DecisionError::Conflict(
                            "candidate already has a different approved Memory".into(),
                        ))
                    }
                }
            }
        }
        let version = input.proposal_version.ok_or_else(|| {
            DecisionError::Validation("proposalVersion must be a positive integer".into())
        })?;
        let approved = approve_external_transaction(pool, &input, &proposal, version).await?;
        return Ok(approved);
    }

    if input.proposal.is_some() {
        return Err(DecisionError::Validation(format!(
            "{} decisions must not carry a memory proposal",
            input.decision
        )));
    }
    if let Some(row) = prior {
        let state: String = row.try_get("decision").map_err(DecisionError::Db)?;
        if state != "pending" {
            return decision_response(row, None, None);
        }
        let Some(version) = input.proposal_version else {
            return Err(DecisionError::Validation(
                "proposalVersion must be a positive integer".into(),
            ));
        };
        if let Some(settled) = settle_external_non_approval(pool, &input, version).await? {
            return Ok(settled);
        }
        let latest = list_external_decisions(pool, &input.external_ref)
            .await?
            .into_iter()
            .find(|entry| {
                entry
                    .get("candidateId")
                    .and_then(Value::as_str)
                    .is_some_and(|candidate| candidate == input.candidate_id)
                    && entry
                        .get("decision")
                        .and_then(Value::as_str)
                        .is_some_and(|decision| decision == input.decision)
            });
        if let Some(entry) = latest {
            return Ok(entry);
        }
        return Err(DecisionError::Conflict(
            "proposal was already decided or replaced".into(),
        ));
    }
    Err(DecisionError::NotFound(
        "no pending proposal exists for this candidate and no decision was recorded".into(),
    ))
}

fn proposal_to_value(proposal: &MemoryProposal) -> Value {
    serde_json::to_value(proposal).unwrap_or(Value::Null)
}

/// Validates a proposed memory with the shared boundary and the external
/// provenance rule (all sources external, all pointing at `external_ref`).
fn prepare_external_proposal(
    raw: &Value,
    external_ref: &str,
) -> Result<MemoryProposal, DecisionError> {
    let proposal = parse_memory(Some(raw)).map_err(|error| match error {
        BoundaryError::Validation(message) => DecisionError::Validation(message),
        BoundaryError::MalformedIdentifier(message) => DecisionError::Validation(message),
    })?;
    if proposal.status != "active"
        || proposal.corpus.as_deref().unwrap_or("canonical") != "canonical"
        || proposal.sources.is_empty()
        || proposal.sources.iter().any(|source| {
            source.kind != "external" || source.external_ref.as_deref() != Some(external_ref)
        })
    {
        return Err(DecisionError::Validation(
            "proposal must be active canonical knowledge with matching OpenCode provenance".into(),
        ));
    }
    Ok(proposal)
}

/// Verifies the SHA-256 candidate identity over the immutable content fields.
fn verify_candidate_identity(
    proposal: &MemoryProposal,
    external_ref: &str,
    candidate_id: &str,
) -> Result<(), DecisionError> {
    if proposal_identity_candidate_id(proposal, external_ref) != candidate_id {
        return Err(DecisionError::Validation(
            "candidateId does not match the immutable proposal content".into(),
        ));
    }
    Ok(())
}

async fn assert_project_scope(
    pool: &sqlx::PgPool,
    proposal: &MemoryProposal,
) -> Result<(), DecisionError> {
    if proposal.scope == "project" {
        let Some(project_id) = proposal.project_id.as_deref() else {
            return Err(DecisionError::Validation(
                "approved Memory project must match the decision session".into(),
            ));
        };
        let exists = sqlx::query("SELECT 1 FROM projects WHERE id = $1")
            .bind(parse_uuid(project_id)?)
            .fetch_optional(pool)
            .await
            .map_err(DecisionError::Db)?;
        if exists.is_none() {
            return Err(DecisionError::Validation(format!(
                "Unknown project: {project_id}"
            )));
        }
        if !proposal.feature_ids.is_empty() {
            let rows = sqlx::query("SELECT id FROM features WHERE project_id = $1")
                .bind(parse_uuid(project_id)?)
                .fetch_all(pool)
                .await
                .map_err(DecisionError::Db)?;
            let known: std::collections::HashSet<String> = rows
                .iter()
                .filter_map(|row| {
                    row.try_get::<sqlx::types::Uuid, _>("id")
                        .ok()
                        .map(|id| id.to_string())
                })
                .collect();
            if proposal
                .feature_ids
                .iter()
                .any(|feature| !known.contains(feature))
            {
                return Err(DecisionError::Validation(format!(
                    "Feature does not belong to project {project_id}"
                )));
            }
        }
    }
    Ok(())
}

fn parse_uuid(raw: &str) -> Result<sqlx::types::Uuid, DecisionError> {
    sqlx::types::Uuid::parse_str(raw)
        .map_err(|_| DecisionError::Validation("A supplied identifier is invalid".into()))
}

fn memory_equal(left: &MemoryProposal, right: &MemoryProposal) -> bool {
    json_equivalent(&canonical_proposal(left), &canonical_proposal(right))
}

/// Canonical form for value equality: corpus defaults, sorted tags,
/// features, and sources (mirrors the incumbent canonicalMemory).
fn canonical_proposal(proposal: &MemoryProposal) -> Value {
    let mut tags: Vec<String> = proposal
        .tags
        .iter()
        .map(|tag| ma_application::memory::normalize_tag(tag))
        .collect();
    tags.sort();
    tags.dedup();
    let mut features = proposal.feature_ids.clone();
    features.sort();
    let mut sources: Vec<Value> = proposal
        .sources
        .iter()
        .map(|source| serde_json::to_value(source).unwrap_or(Value::Null))
        .collect();
    sources.sort_by(|left, right| {
        left.get("id")
            .and_then(Value::as_str)
            .cmp(&right.get("id").and_then(Value::as_str))
    });
    serde_json::json!({
        "id": proposal.id,
        "type": proposal.kind,
        "scope": proposal.scope,
        "projectId": proposal.project_id.clone(),
        "featureIds": features,
        "title": proposal.title,
        "content": proposal.content,
        "summary": proposal.summary,
        "importance": proposal.importance,
        "confidence": proposal.confidence,
        "status": proposal.status,
        "origin": proposal.origin,
        "corpus": proposal.corpus.clone().unwrap_or_else(|| "canonical".into()),
        "sources": sources,
        "tags": tags,
        "createdAt": proposal.created_at,
        "updatedAt": proposal.updated_at,
        "knowledgeEffectiveAt": proposal.knowledge_effective_at.clone(),
    })
}

async fn load_memory_proposal(
    pool: &sqlx::PgPool,
    memory_id: &str,
) -> Result<Option<MemoryProposal>, DecisionError> {
    let uuid = parse_uuid(memory_id)?;
    let row =
        sqlx::query("SELECT *, confidence::text AS confidence_text FROM memories WHERE id = $1")
            .bind(uuid)
            .fetch_optional(pool)
            .await
            .map_err(DecisionError::Db)?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(memory_row_to_proposal(pool, &row).await?))
}

async fn memory_row_to_proposal(
    pool: &sqlx::PgPool,
    row: &sqlx::postgres::PgRow,
) -> Result<MemoryProposal, DecisionError> {
    use sqlx::types::Uuid;
    let id: Uuid = row.try_get("id").map_err(DecisionError::Db)?;
    let sources =
        sqlx::query("SELECT * FROM memory_sources WHERE memory_id = $1 ORDER BY created_at")
            .bind(id)
            .fetch_all(pool)
            .await
            .map_err(DecisionError::Db)?;
    let tag_rows = sqlx::query(
        "SELECT t.name FROM tags t JOIN memory_tags mt ON mt.tag_id = t.id WHERE mt.memory_id = $1 ORDER BY t.name",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .map_err(DecisionError::Db)?;
    let feature_rows = sqlx::query("SELECT feature_id FROM memory_features WHERE memory_id = $1")
        .bind(id)
        .fetch_all(pool)
        .await
        .map_err(DecisionError::Db)?;
    let project_id: Option<Uuid> = row.try_get("project_id").map_err(DecisionError::Db)?;
    let status: String = row.try_get("status").map_err(DecisionError::Db)?;
    let corpus: Option<String> = row.try_get::<Option<String>, _>("corpus").unwrap_or(None);
    // NUMERIC decodes as text (incumbent persistence pattern); parse to f64.
    let confidence: f64 = row
        .try_get::<String, _>("confidence_text")
        .ok()
        .and_then(|text| text.parse::<f64>().ok())
        .unwrap_or(0.0);
    let created: chrono::DateTime<chrono::Utc> =
        row.try_get("created_at").map_err(DecisionError::Db)?;
    let updated: chrono::DateTime<chrono::Utc> =
        row.try_get("updated_at").map_err(DecisionError::Db)?;
    let effective: Option<chrono::DateTime<chrono::Utc>> = row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("knowledge_effective_at")
        .unwrap_or(None);
    let mut memory_sources = Vec::new();
    for source in sources {
        let sid: Uuid = source.try_get("id").map_err(DecisionError::Db)?;
        let kind: String = source.try_get("kind").map_err(DecisionError::Db)?;
        let role: String = source.try_get("role").map_err(DecisionError::Db)?;
        let session_id: Option<Uuid> = source.try_get("session_id").map_err(DecisionError::Db)?;
        let record_id: Option<Uuid> = source.try_get("record_id").map_err(DecisionError::Db)?;
        let external_ref: Option<String> =
            source.try_get("external_ref").map_err(DecisionError::Db)?;
        let excerpt: Option<String> = source.try_get("excerpt").map_err(DecisionError::Db)?;
        let note: Option<String> = source.try_get("note").map_err(DecisionError::Db)?;
        memory_sources.push(ma_application::memory::MemorySource {
            id: sid.to_string(),
            kind,
            role,
            session_id: session_id.map(|id| id.to_string()),
            record_id: record_id.map(|id| id.to_string()),
            external_ref,
            excerpt,
            note,
        });
    }
    Ok(MemoryProposal {
        id: id.to_string(),
        kind: row.try_get("type").map_err(DecisionError::Db)?,
        scope: row.try_get("scope").map_err(DecisionError::Db)?,
        project_id: project_id.map(|id| id.to_string()),
        feature_ids: feature_rows
            .iter()
            .filter_map(|row| {
                row.try_get::<Uuid, _>("feature_id")
                    .ok()
                    .map(|id| id.to_string())
            })
            .collect(),
        title: row.try_get("title").map_err(DecisionError::Db)?,
        content: row.try_get("content").map_err(DecisionError::Db)?,
        summary: row.try_get("summary").map_err(DecisionError::Db)?,
        tags: tag_rows
            .iter()
            .filter_map(|row| row.try_get::<String, _>("name").ok())
            .collect(),
        importance: row.try_get("importance").map_err(DecisionError::Db)?,
        confidence: serde_json::Number::from_f64(confidence).unwrap_or(serde_json::Number::from(0)),
        status,
        origin: row
            .try_get::<Option<String>, _>("origin")
            .unwrap_or(None)
            .unwrap_or_else(|| "human".into()),
        corpus,
        sources: memory_sources,
        created_at: created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        updated_at: updated.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        knowledge_effective_at: effective
            .map(|instant| instant.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    })
}

fn stored_memory_to_value(memory: &MemoryProposal) -> Value {
    proposal_to_value(memory)
}

/// Atomic approval: insert the memory aggregate and advance the existing
/// pending row in place (same id). Any failure rolls back everything.
async fn approve_external_transaction(
    pool: &sqlx::PgPool,
    input: &ExternalDecisionInput,
    proposal: &MemoryProposal,
    version: i64,
) -> Result<Value, DecisionError> {
    verify_candidate_identity(proposal, &input.external_ref, &input.candidate_id)?;
    let prior = sqlx::query(
        "SELECT * FROM memory_decisions WHERE external_ref = $1 AND candidate_id = $2 AND actor = 'human'",
    )
    .bind(&input.external_ref)
    .bind(&input.candidate_id)
    .fetch_optional(pool)
    .await
    .map_err(DecisionError::Db)?;
    let prior = prior.ok_or_else(|| {
        DecisionError::Conflict(
            "durable proposal is no longer pending at the approved version".into(),
        )
    })?;
    let prior_id: sqlx::types::Uuid = prior.try_get("id").map_err(DecisionError::Db)?;
    let decided_at = chrono::Utc::now();

    let mut tx: Transaction<'_, Postgres> = pool.begin().await.map_err(DecisionError::Db)?;
    let outcome: Result<(), DecisionError> = async {
        if let Some(existing) = load_memory_proposal_tx(&mut tx, &proposal.id).await? {
            if !memory_equal(&existing, proposal) {
                return Err(DecisionError::Conflict(format!(
                    "Memory \"{}\" already exists with different content",
                    proposal.id
                )));
            }
        } else {
            insert_memory_aggregate(&mut tx, proposal).await?;
        }
        let advanced = sqlx::query(
            "UPDATE memory_decisions SET decision = 'approved', note = $4, memory_id = $5, decided_at = $6 \
             WHERE external_ref = $1 AND candidate_id = $2 AND proposal_version = $3 \
               AND decision = 'pending' AND actor = 'human' AND proposal_json IS NOT NULL",
        )
        .bind(&input.external_ref)
        .bind(&input.candidate_id)
        .bind(version as i32)
        .bind(input.note.clone())
        .bind(parse_uuid(&proposal.id)?)
        .bind(decided_at)
        .execute(&mut *tx)
        .await
        .map_err(DecisionError::Db)?;
        if advanced.rows_affected() != 1 {
            return Err(DecisionError::Conflict(
                "durable proposal is no longer pending at the approved version".into(),
            ));
        }
        tx.commit().await.map_err(DecisionError::Db)?;
        Ok(())
    }
    .await;
    if let Err(error) = outcome {
        if matches!(error, DecisionError::Conflict(_)) {
            if let Some(reconciled) = reconcile_external_approval(pool, input, proposal).await? {
                return Ok(reconciled);
            }
        }
        return Err(error);
    }
    let memory = load_memory_proposal(pool, &proposal.id)
        .await?
        .ok_or_else(|| {
            DecisionError::Conflict("approved Memory was not durable after commit".into())
        })?;
    if !memory_equal(&memory, proposal) {
        return Err(DecisionError::Conflict(
            "approved Memory was not durable with the expected provenance".into(),
        ));
    }
    let row = sqlx::query("SELECT * FROM memory_decisions WHERE id = $1")
        .bind(prior_id)
        .fetch_one(pool)
        .await
        .map_err(DecisionError::Db)?;
    decision_response(
        &row,
        Some(&proposal_to_value(proposal)),
        Some(&stored_memory_to_value(&memory)),
    )
}

async fn reconcile_external_approval(
    pool: &sqlx::PgPool,
    input: &ExternalDecisionInput,
    proposal: &MemoryProposal,
) -> Result<Option<Value>, DecisionError> {
    let row = sqlx::query(
        "SELECT * FROM memory_decisions WHERE external_ref = $1 AND candidate_id = $2 AND actor = 'human'",
    )
    .bind(&input.external_ref)
    .bind(&input.candidate_id)
    .fetch_optional(pool)
    .await
    .map_err(DecisionError::Db)?;
    let Some(row) = row else { return Ok(None) };
    let state: String = row.try_get("decision").map_err(DecisionError::Db)?;
    if state != "approved" {
        return Ok(None);
    }
    let memory_id: Option<String> = row
        .try_get::<Option<sqlx::types::Uuid>, _>("memory_id")
        .map(|id| id.map(|id| id.to_string()))
        .map_err(DecisionError::Db)?;
    let Some(memory_id) = memory_id else {
        return Ok(None);
    };
    if memory_id != proposal.id {
        return Err(DecisionError::Conflict(
            "decision identity resolved to a different Memory".into(),
        ));
    }
    let Some(stored) = load_memory_proposal(pool, &memory_id).await? else {
        return Ok(None);
    };
    if !memory_equal(&stored, proposal) {
        return Err(DecisionError::Conflict(
            "candidate already has a different approved Memory".into(),
        ));
    }
    Ok(Some(decision_response(
        &row,
        Some(&proposal_to_value(proposal)),
        Some(&stored_memory_to_value(&stored)),
    )?))
}

async fn load_memory_proposal_tx(
    tx: &mut Transaction<'_, Postgres>,
    memory_id: &str,
) -> Result<Option<MemoryProposal>, DecisionError> {
    let uuid = parse_uuid(memory_id)?;
    let row =
        sqlx::query("SELECT *, confidence::text AS confidence_text FROM memories WHERE id = $1")
            .bind(uuid)
            .fetch_optional(&mut **tx)
            .await
            .map_err(DecisionError::Db)?;
    let Some(row) = row else { return Ok(None) };
    let sources =
        sqlx::query("SELECT * FROM memory_sources WHERE memory_id = $1 ORDER BY created_at")
            .bind(uuid)
            .fetch_all(&mut **tx)
            .await
            .map_err(DecisionError::Db)?;
    let tag_rows = sqlx::query(
        "SELECT t.name FROM tags t JOIN memory_tags mt ON mt.tag_id = t.id WHERE mt.memory_id = $1 ORDER BY t.name",
    )
    .bind(uuid)
    .fetch_all(&mut **tx)
    .await
    .map_err(DecisionError::Db)?;
    let feature_rows = sqlx::query("SELECT feature_id FROM memory_features WHERE memory_id = $1")
        .bind(uuid)
        .fetch_all(&mut **tx)
        .await
        .map_err(DecisionError::Db)?;
    build_proposal_from_parts(&row, &sources, &tag_rows, &feature_rows)
}

fn build_proposal_from_parts(
    row: &sqlx::postgres::PgRow,
    sources: &[sqlx::postgres::PgRow],
    tag_rows: &[sqlx::postgres::PgRow],
    feature_rows: &[sqlx::postgres::PgRow],
) -> Result<Option<MemoryProposal>, DecisionError> {
    use sqlx::types::Uuid;
    let id: Uuid = row.try_get("id").map_err(DecisionError::Db)?;
    let project_id: Option<Uuid> = row.try_get("project_id").map_err(DecisionError::Db)?;
    let confidence: f64 = row
        .try_get::<String, _>("confidence_text")
        .ok()
        .and_then(|text| text.parse::<f64>().ok())
        .unwrap_or(0.0);
    let created: chrono::DateTime<chrono::Utc> =
        row.try_get("created_at").map_err(DecisionError::Db)?;
    let updated: chrono::DateTime<chrono::Utc> =
        row.try_get("updated_at").map_err(DecisionError::Db)?;
    let effective: Option<chrono::DateTime<chrono::Utc>> = row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("knowledge_effective_at")
        .unwrap_or(None);
    let mut memory_sources = Vec::new();
    for source in sources {
        let sid: Uuid = source.try_get("id").map_err(DecisionError::Db)?;
        memory_sources.push(ma_application::memory::MemorySource {
            id: sid.to_string(),
            kind: source.try_get("kind").map_err(DecisionError::Db)?,
            role: source.try_get("role").map_err(DecisionError::Db)?,
            session_id: source
                .try_get::<Option<Uuid>, _>("session_id")
                .map_err(DecisionError::Db)?
                .map(|value| value.to_string()),
            record_id: source
                .try_get::<Option<Uuid>, _>("record_id")
                .map_err(DecisionError::Db)?
                .map(|value| value.to_string()),
            external_ref: source.try_get("external_ref").map_err(DecisionError::Db)?,
            excerpt: source.try_get("excerpt").map_err(DecisionError::Db)?,
            note: source.try_get("note").map_err(DecisionError::Db)?,
        });
    }
    Ok(Some(MemoryProposal {
        id: id.to_string(),
        kind: row.try_get("type").map_err(DecisionError::Db)?,
        scope: row.try_get("scope").map_err(DecisionError::Db)?,
        project_id: project_id.map(|value| value.to_string()),
        feature_ids: feature_rows
            .iter()
            .filter_map(|row| {
                row.try_get::<Uuid, _>("feature_id")
                    .ok()
                    .map(|value| value.to_string())
            })
            .collect(),
        title: row.try_get("title").map_err(DecisionError::Db)?,
        content: row.try_get("content").map_err(DecisionError::Db)?,
        summary: row.try_get("summary").map_err(DecisionError::Db)?,
        tags: tag_rows
            .iter()
            .filter_map(|row| row.try_get::<String, _>("name").ok())
            .collect(),
        importance: row.try_get("importance").map_err(DecisionError::Db)?,
        confidence: serde_json::Number::from_f64(confidence).unwrap_or(serde_json::Number::from(0)),
        status: row.try_get("status").map_err(DecisionError::Db)?,
        origin: row
            .try_get::<Option<String>, _>("origin")
            .unwrap_or(None)
            .unwrap_or_else(|| "human".into()),
        corpus: row.try_get::<Option<String>, _>("corpus").unwrap_or(None),
        sources: memory_sources,
        created_at: created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        updated_at: updated.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        knowledge_effective_at: effective
            .map(|instant| instant.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    }))
}

async fn insert_memory_aggregate(
    tx: &mut Transaction<'_, Postgres>,
    proposal: &MemoryProposal,
) -> Result<(), DecisionError> {
    use sqlx::types::Uuid;
    let memory_id = parse_uuid(&proposal.id)?;
    let project_id = match proposal.project_id.as_deref() {
        Some(raw) => Some(parse_uuid(raw)?),
        None => None,
    };
    let created = parse_instant(&proposal.created_at)?;
    let updated = parse_instant(&proposal.updated_at)?;
    let effective = match proposal.knowledge_effective_at.as_deref() {
        Some(raw) => Some(parse_instant(raw)?),
        None => None,
    };
    let confidence = proposal.confidence.as_f64().unwrap_or(0.0);
    sqlx::query(
        "INSERT INTO memories (id, type, scope, project_id, title, content, summary, importance, \
         confidence, status, origin, corpus, created_at, updated_at, knowledge_effective_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
    )
    .bind(memory_id)
    .bind(&proposal.kind)
    .bind(&proposal.scope)
    .bind(project_id)
    .bind(&proposal.title)
    .bind(&proposal.content)
    .bind(&proposal.summary)
    .bind(&proposal.importance)
    .bind(confidence)
    .bind(&proposal.status)
    .bind(&proposal.origin)
    .bind(
        proposal
            .corpus
            .clone()
            .unwrap_or_else(|| "canonical".into()),
    )
    .bind(created)
    .bind(updated)
    .bind(effective)
    .execute(&mut **tx)
    .await
    .map_err(DecisionError::Db)?;
    for source in &proposal.sources {
        insert_memory_source(tx, &memory_id, source).await?;
    }
    if !proposal.tags.is_empty() {
        let mut seen = std::collections::HashSet::new();
        for tag in &proposal.tags {
            let normalized = normalize_tag(tag);
            if !seen.insert(normalized.clone()) {
                continue;
            }
            let tag_id: Uuid = sqlx::query(
                "INSERT INTO tags (id, name) VALUES ($1, $2) \
                 ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
            )
            .bind(Uuid::from_u128(uuid7_u128()?))
            .bind(&normalized)
            .fetch_one(&mut **tx)
            .await
            .map_err(DecisionError::Db)?
            .try_get("id")
            .map_err(DecisionError::Db)?;
            sqlx::query("INSERT INTO memory_tags (memory_id, tag_id) VALUES ($1, $2)")
                .bind(memory_id)
                .bind(tag_id)
                .execute(&mut **tx)
                .await
                .map_err(DecisionError::Db)?;
        }
    }
    for feature in &proposal.feature_ids {
        sqlx::query("INSERT INTO memory_features (memory_id, feature_id) VALUES ($1, $2)")
            .bind(memory_id)
            .bind(parse_uuid(feature)?)
            .execute(&mut **tx)
            .await
            .map_err(DecisionError::Db)?;
    }
    Ok(())
}

fn uuid7_u128() -> Result<u128, DecisionError> {
    let raw = new_uuid7()
        .map_err(|_| DecisionError::Validation("failed to assign an identifier".into()))?;
    sqlx::types::Uuid::parse_str(&raw)
        .map(|id| id.as_u128())
        .map_err(|_| DecisionError::Validation("failed to assign an identifier".into()))
}

async fn insert_memory_source(
    tx: &mut Transaction<'_, Postgres>,
    memory_id: &sqlx::types::Uuid,
    source: &ma_application::memory::MemorySource,
) -> Result<(), DecisionError> {
    if source.kind == "raw_record" && (source.session_id.is_none() || source.record_id.is_none()) {
        return Err(DecisionError::Validation(format!(
            "raw_record source {} requires sessionId and recordId",
            source.id
        )));
    }
    if source.kind == "external" && source.external_ref.is_none() {
        return Err(DecisionError::Validation(format!(
            "external source {} requires externalRef",
            source.id
        )));
    }
    let session_id = match source.session_id.as_deref() {
        Some(raw) => Some(parse_uuid(raw)?),
        None => None,
    };
    let record_id = match source.record_id.as_deref() {
        Some(raw) => Some(parse_uuid(raw)?),
        None => None,
    };
    sqlx::query(
        "INSERT INTO memory_sources (id, memory_id, kind, role, session_id, record_id, external_ref, excerpt, note) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(parse_uuid(&source.id)?)
    .bind(*memory_id)
    .bind(&source.kind)
    .bind(&source.role)
    .bind(session_id)
    .bind(record_id)
    .bind(source.external_ref.clone())
    .bind(source.excerpt.clone())
    .bind(source.note.clone())
    .execute(&mut **tx)
    .await
    .map_err(|error| {
        if let sqlx::Error::Database(db) = &error {
            if db.code().as_deref() == Some("23503") {
                return DecisionError::Validation(format!(
                    "Source {} cites unknown session or record",
                    source.id
                ));
            }
        }
        DecisionError::Db(error)
    })?;
    Ok(())
}

fn parse_instant(raw: &str) -> Result<chrono::DateTime<chrono::Utc>, DecisionError> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|fixed| fixed.with_timezone(&chrono::Utc))
        .map_err(|_| DecisionError::Validation("proposal carries an invalid timestamp".into()))
}

/// Settles a rejected/deferred external proposal against the pending row.
async fn settle_external_non_approval(
    pool: &sqlx::PgPool,
    input: &ExternalDecisionInput,
    version: i64,
) -> Result<Option<Value>, DecisionError> {
    let new_id = new_uuid7()
        .map_err(|_| DecisionError::Validation("failed to assign an identifier".into()))?;
    let decided_at = chrono::Utc::now();
    let updated = sqlx::query(
        "UPDATE memory_decisions SET decision = $4, note = $5, decided_at = $6 \
         WHERE external_ref = $1 AND candidate_id = $2 AND proposal_version = $3 AND decision = 'pending' \
         RETURNING *",
    )
    .bind(&input.external_ref)
    .bind(&input.candidate_id)
    .bind(version as i32)
    .bind(&input.decision)
    .bind(input.note.clone())
    .bind(decided_at)
    .fetch_optional(pool)
    .await
    .map_err(DecisionError::Db)?;
    match updated {
        Some(row) => Ok(Some(decision_response(&row, None, None)?)),
        None => {
            let _ = new_id;
            Ok(None)
        }
    }
}

fn is_duplicate_key(error: &sqlx::Error) -> bool {
    matches!(error, sqlx::Error::Database(db) if db.code().as_deref() == Some("23505"))
}

async fn list_external_decisions(
    pool: &sqlx::PgPool,
    external_ref: &str,
) -> Result<Vec<Value>, DecisionError> {
    let rows = sqlx::query(
        "SELECT * FROM memory_decisions WHERE external_ref = $1 ORDER BY created_at DESC, id ASC",
    )
    .bind(external_ref)
    .fetch_all(pool)
    .await
    .map_err(DecisionError::Db)?;
    rows.iter()
        .map(|row| decision_response(row, None, None))
        .collect()
}

// --- archive (session-grounded) decisions ------------------------------------

async fn settle_archive(
    pool: &sqlx::PgPool,
    session_uuid: &str,
    input: ArchiveDecisionInput,
) -> Result<Value, DecisionError> {
    let session_id = parse_uuid(session_uuid)?;
    let session = sqlx::query("SELECT project_id FROM sessions WHERE id = $1")
        .bind(session_id)
        .fetch_optional(pool)
        .await
        .map_err(DecisionError::Db)?;
    let Some(session) = session else {
        return Err(DecisionError::NotFound(format!(
            "Session \"{session_uuid}\" was not found"
        )));
    };
    let session_project: Option<sqlx::types::Uuid> =
        session.try_get("project_id").map_err(DecisionError::Db)?;

    if input.decision == "approved" {
        let Some(raw) = input.proposal.clone() else {
            return Err(DecisionError::Validation(
                "approved decisions require the fully-formed memory proposal".into(),
            ));
        };
        let proposal = parse_memory(Some(&raw)).map_err(|error| match error {
            BoundaryError::Validation(message) => DecisionError::Validation(message),
            BoundaryError::MalformedIdentifier(message) => DecisionError::Validation(message),
        })?;
        assert_archive_approval_context(pool, session_uuid, session_project.as_ref(), &proposal)
            .await?;
        assert_artifact_context(pool, session_uuid, &proposal, input.artifact.as_ref()).await?;
        let existing = sqlx::query(
            "SELECT * FROM memory_decisions WHERE session_id = $1 AND candidate_id = $2 AND decision = $3 AND actor = 'human'",
        )
        .bind(session_id)
        .bind(&input.candidate_id)
        .bind(&input.decision)
        .fetch_optional(pool)
        .await
        .map_err(DecisionError::Db)?;
        if let Some(row) = existing {
            let memory_id: Option<String> = row
                .try_get::<Option<sqlx::types::Uuid>, _>("memory_id")
                .map(|id| id.map(|id| id.to_string()))
                .map_err(DecisionError::Db)?;
            let stored = match memory_id {
                Some(id) => load_memory_proposal(pool, &id).await?,
                None => None,
            };
            match stored {
                Some(memory) if memory_equal(&memory, &proposal) => {
                    return Ok(serde_json::json!({
                        "decision": decision_response(&row, None, None)?,
                        "memory": stored_memory_to_value(&memory),
                    }))
                }
                _ => {
                    return Err(DecisionError::Conflict(
                        "candidate already has a different approved Memory".into(),
                    ))
                }
            }
        }
        let mut tx: Transaction<'_, Postgres> = pool.begin().await.map_err(DecisionError::Db)?;
        let decision_id = new_uuid7()
            .map_err(|_| DecisionError::Validation("failed to assign an identifier".into()))?;
        let created_at = chrono::Utc::now();
        if load_memory_proposal_tx(&mut tx, &proposal.id)
            .await?
            .is_some()
        {
            return Err(DecisionError::Conflict(format!(
                "Memory \"{}\" already exists",
                proposal.id
            )));
        }
        insert_memory_aggregate(&mut tx, &proposal).await?;
        sqlx::query(
            "INSERT INTO memory_decisions (id, candidate_id, session_id, decision, actor, note, memory_id, created_at) \
             VALUES ($1,$2,$3,'approved','human',$4,$5,$6)",
        )
        .bind(parse_uuid(&decision_id)?)
        .bind(&input.candidate_id)
        .bind(session_id)
        .bind(input.note.clone())
        .bind(parse_uuid(&proposal.id)?)
        .bind(created_at)
        .execute(&mut *tx)
        .await
        .map_err(DecisionError::Db)?;
        tx.commit().await.map_err(DecisionError::Db)?;
        let memory = load_memory_proposal(pool, &proposal.id)
            .await?
            .ok_or_else(|| {
                DecisionError::Conflict("approved Memory was not durable after commit".into())
            })?;
        let row = sqlx::query(
            "SELECT * FROM memory_decisions WHERE session_id = $1 AND candidate_id = $2 AND decision = 'approved' AND actor = 'human'",
        )
        .bind(session_id)
        .bind(&input.candidate_id)
        .fetch_one(pool)
        .await
        .map_err(DecisionError::Db)?;
        return Ok(serde_json::json!({
            "decision": decision_response(&row, None, None)?,
            "memory": stored_memory_to_value(&memory),
        }));
    }

    if input.proposal.is_some() {
        return Err(DecisionError::Validation(format!(
            "{} decisions must not carry a memory proposal",
            input.decision
        )));
    }
    if input.artifact.is_some() {
        return Err(DecisionError::Validation(format!(
            "{} decisions must not carry a topic artifact",
            input.decision
        )));
    }
    let existing = sqlx::query(
        "SELECT * FROM memory_decisions WHERE session_id = $1 AND candidate_id = $2 AND decision = $3 AND actor = 'human'",
    )
    .bind(session_id)
    .bind(&input.candidate_id)
    .bind(&input.decision)
    .fetch_optional(pool)
    .await
    .map_err(DecisionError::Db)?;
    if let Some(row) = existing {
        return Ok(serde_json::json!({ "decision": decision_response(&row, None, None)? }));
    }
    let decision_id = new_uuid7()
        .map_err(|_| DecisionError::Validation("failed to assign an identifier".into()))?;
    let created_at = chrono::Utc::now();
    let inserted = sqlx::query(
        "INSERT INTO memory_decisions (id, candidate_id, session_id, decision, actor, note, created_at) \
         VALUES ($1,$2,$3,$4,'human',$5,$6) RETURNING *",
    )
    .bind(parse_uuid(&decision_id)?)
    .bind(&input.candidate_id)
    .bind(session_id)
    .bind(&input.decision)
    .bind(input.note.clone())
    .bind(created_at)
    .fetch_optional(pool)
    .await;
    match inserted {
        Ok(Some(row)) => {
            Ok(serde_json::json!({ "decision": decision_response(&row, None, None)? }))
        }
        Ok(None) => Err(DecisionError::Conflict("decision already recorded".into())),
        Err(error) if is_duplicate_key(&error) => {
            let listed = sqlx::query(
                "SELECT * FROM memory_decisions WHERE session_id = $1 ORDER BY created_at DESC, id ASC",
            )
            .bind(session_id)
            .fetch_all(pool)
            .await
            .map_err(DecisionError::Db)?;
            if let Some(row) = listed.iter().find(|row| {
                row.try_get::<String, _>("candidate_id")
                    .is_ok_and(|candidate| candidate == input.candidate_id)
                    && row
                        .try_get::<String, _>("decision")
                        .is_ok_and(|decision| decision == input.decision)
                    && row
                        .try_get::<String, _>("actor")
                        .is_ok_and(|actor| actor == "human")
            }) {
                return Ok(serde_json::json!({ "decision": decision_response(row, None, None)? }));
            }
            Err(DecisionError::Conflict("decision already recorded".into()))
        }
        Err(error) => Err(DecisionError::Db(error)),
    }
}

async fn assert_archive_approval_context(
    pool: &sqlx::PgPool,
    session_uuid: &str,
    session_project: Option<&sqlx::types::Uuid>,
    proposal: &MemoryProposal,
) -> Result<(), DecisionError> {
    if proposal.status != "active" {
        return Err(DecisionError::Validation(
            "approved Memory must be active".into(),
        ));
    }
    if proposal.corpus.as_deref() == Some("fixture") {
        return Err(DecisionError::Validation(
            "approved Memory must be canonical, not fixture data".into(),
        ));
    }
    match (session_project, proposal.scope.as_str()) {
        (None, "global") if proposal.project_id.is_none() => {}
        (Some(expected), "project")
            if proposal.project_id.as_deref() == Some(&expected.to_string()) => {}
        _ => {
            return Err(DecisionError::Validation(
                "approved Memory scope must match the decision session".into(),
            ))
        }
    }
    let raw_sources: Vec<_> = proposal
        .sources
        .iter()
        .filter(|source| source.kind == "raw_record")
        .collect();
    if raw_sources.is_empty() {
        return Err(DecisionError::Validation(
            "approved Memory must cite raw evidence from the decision session".into(),
        ));
    }
    if raw_sources
        .iter()
        .any(|source| source.session_id.as_deref() != Some(session_uuid))
    {
        return Err(DecisionError::Validation(
            "approved Memory evidence must belong to the decision session".into(),
        ));
    }
    let session_id = parse_uuid(session_uuid)?;
    for source in raw_sources {
        let Some(record_id) = source.record_id.as_deref() else {
            return Err(DecisionError::Validation(
                "approved Memory must cite raw evidence from the decision session".into(),
            ));
        };
        let exists = sqlx::query("SELECT 1 FROM raw_records WHERE id = $1 AND session_id = $2")
            .bind(parse_uuid(record_id)?)
            .bind(session_id)
            .fetch_optional(pool)
            .await
            .map_err(DecisionError::Db)?;
        if exists.is_none() {
            return Err(DecisionError::Validation(format!(
                "Source {} cites record {record_id} that does not exist in session {session_uuid}",
                source.id
            )));
        }
    }
    Ok(())
}

async fn assert_artifact_context(
    _pool: &sqlx::PgPool,
    _session_uuid: &str,
    _proposal: &MemoryProposal,
    artifact: Option<&Value>,
) -> Result<(), DecisionError> {
    if artifact.is_none() {
        return Ok(());
    }
    // Structural validation only; full evidence-boundary verification lives
    // with the archive read path. Malformed references are refused here.
    let Some(reference) = artifact.and_then(Value::as_object) else {
        return Err(DecisionError::Validation(
            "approved decisions may carry only a valid topic artifact reference".into(),
        ));
    };
    for key in ["topicId", "artifactId", "sourceFingerprint", "documentHash"] {
        let valid = reference
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|value| value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit()));
        if !valid {
            return Err(DecisionError::Validation(
                "topic artifact reference is malformed".into(),
            ));
        }
    }
    Ok(())
}

async fn list_session_decisions(
    pool: &sqlx::PgPool,
    session_uuid: &str,
) -> Result<Vec<Value>, DecisionError> {
    let session_id = parse_uuid(session_uuid)?;
    let session = sqlx::query("SELECT id FROM sessions WHERE id = $1")
        .bind(session_id)
        .fetch_optional(pool)
        .await
        .map_err(DecisionError::Db)?;
    if session.is_none() {
        return Err(DecisionError::NotFound(format!(
            "Session \"{session_uuid}\" was not found"
        )));
    }
    let rows = sqlx::query(
        "SELECT * FROM memory_decisions WHERE session_id = $1 ORDER BY created_at DESC, id ASC",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await
    .map_err(DecisionError::Db)?;
    rows.iter()
        .map(|row| decision_response(row, None, None))
        .collect()
}

// --- row rendering (incumbent MemoryDecisionRecord shape) --------------------

fn decision_response(
    row: &sqlx::postgres::PgRow,
    proposal_override: Option<&Value>,
    memory_override: Option<&Value>,
) -> Result<Value, DecisionError> {
    use sqlx::types::Uuid;
    let id: Uuid = row.try_get("id").map_err(DecisionError::Db)?;
    let candidate_id: String = row.try_get("candidate_id").map_err(DecisionError::Db)?;
    let session_id: Option<Uuid> = row.try_get("session_id").map_err(DecisionError::Db)?;
    let external_ref: Option<String> = row.try_get("external_ref").map_err(DecisionError::Db)?;
    let decision: String = row.try_get("decision").map_err(DecisionError::Db)?;
    let actor: String = row.try_get("actor").map_err(DecisionError::Db)?;
    let note: Option<String> = row.try_get("note").map_err(DecisionError::Db)?;
    let memory_id: Option<Uuid> = row.try_get("memory_id").map_err(DecisionError::Db)?;
    let proposal_json: Option<Value> = row.try_get("proposal_json").map_err(DecisionError::Db)?;
    let proposal_context: Option<Value> =
        row.try_get("proposal_context").map_err(DecisionError::Db)?;
    let proposal_version: Option<i32> =
        row.try_get("proposal_version").map_err(DecisionError::Db)?;
    let presented_at: Option<chrono::DateTime<chrono::Utc>> =
        row.try_get("presented_at").map_err(DecisionError::Db)?;
    let decided_at: Option<chrono::DateTime<chrono::Utc>> =
        row.try_get("decided_at").map_err(DecisionError::Db)?;
    let created_at: chrono::DateTime<chrono::Utc> =
        row.try_get("created_at").map_err(DecisionError::Db)?;

    let mut record = serde_json::Map::new();
    record.insert("id".into(), Value::String(id.to_string()));
    record.insert("candidateId".into(), Value::String(candidate_id));
    if let Some(session) = session_id {
        record.insert("sessionId".into(), Value::String(session.to_string()));
    }
    if let Some(external) = external_ref {
        record.insert("externalRef".into(), Value::String(external));
    }
    record.insert("decision".into(), Value::String(decision));
    record.insert("actor".into(), Value::String(actor));
    if let Some(note) = note {
        record.insert("note".into(), Value::String(note));
    }
    if let Some(memory) = memory_id {
        record.insert("memoryId".into(), Value::String(memory.to_string()));
    }
    if let Some(proposal) = proposal_override.or(proposal_json.as_ref()) {
        record.insert("proposal".into(), proposal.clone());
    }
    if let Some(context) = proposal_context {
        if let Some(artifact) = context.get("artifact").cloned() {
            record.insert("artifact".into(), artifact);
        }
        record.insert("proposalContext".into(), context);
    }
    if let Some(version) = proposal_version {
        record.insert(
            "proposalVersion".into(),
            Value::Number(serde_json::Number::from(version as i64)),
        );
    }
    if let Some(presented) = presented_at {
        record.insert(
            "presentedAt".into(),
            Value::String(presented.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
    }
    if let Some(decided) = decided_at {
        record.insert(
            "decidedAt".into(),
            Value::String(decided.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
    }
    record.insert(
        "createdAt".into(),
        Value::String(created_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    );
    let mut envelope = serde_json::Map::new();
    envelope.insert("decision".into(), Value::Object(record));
    if let Some(memory) = memory_override {
        envelope.insert("memory".into(), memory.clone());
    }
    Ok(Value::Object(envelope))
}

#[cfg(test)]
mod decision_ttl_tests {
    use super::*;
    use chrono::TimeZone;

    fn instant(millis: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc
            .timestamp_millis_opt(millis)
            .single()
            .expect("valid test instant")
    }

    #[test]
    fn fresh_proposal_is_not_stale() {
        assert!(!proposal_stale(instant(1_000), instant(2_000), 7_000));
    }

    #[test]
    fn boundary_is_exclusive() {
        // Exactly TTL old is still actionable; only strictly older expires.
        assert!(!proposal_stale(instant(0), instant(7_000), 7_000));
        assert!(proposal_stale(instant(0), instant(7_001), 7_000));
    }

    #[test]
    fn old_proposal_is_stale() {
        assert!(proposal_stale(
            instant(0),
            instant(8 * 24 * 60 * 60 * 1000),
            7 * 24 * 60 * 60 * 1000
        ));
    }

    #[test]
    fn future_created_at_is_never_stale() {
        assert!(!proposal_stale(instant(9_000), instant(1_000), 7_000));
    }
}

#[cfg(test)]
mod decision_actor_tests {
    use super::*;

    fn external_body(actor: Option<Value>) -> Value {
        let mut body = serde_json::json!({
            "externalRef": "opencode:session-actor-test",
            "candidateId": "candidate-1",
            "decision": "approved",
        });
        if let Some(actor) = actor {
            body["actor"] = actor;
        }
        body
    }

    fn archive_body(actor: Option<Value>) -> Value {
        let mut body = serde_json::json!({
            "candidateId": "candidate-1",
            "decision": "rejected",
        });
        if let Some(actor) = actor {
            body["actor"] = actor;
        }
        body
    }

    fn assert_validation<T>(result: Result<T, BoundaryError>) {
        assert!(matches!(result, Err(BoundaryError::Validation(_))));
    }

    #[test]
    fn external_absent_actor_is_rejected() {
        assert_validation(parse_external_decision(&external_body(None)));
    }

    #[test]
    fn external_agent_actor_is_rejected() {
        assert_validation(parse_external_decision(&external_body(Some(
            serde_json::json!("agent"),
        ))));
    }

    #[test]
    fn external_human_actor_is_accepted() {
        let body = external_body(Some(serde_json::json!("human")));
        assert!(parse_external_decision(&body).is_ok());
    }

    #[test]
    fn external_null_actor_is_rejected() {
        assert_validation(parse_external_decision(&external_body(Some(Value::Null))));
    }

    #[test]
    fn archive_absent_actor_is_rejected() {
        assert_validation(parse_archive_decision(&archive_body(None)));
    }

    #[test]
    fn archive_agent_actor_is_rejected() {
        assert_validation(parse_archive_decision(&archive_body(Some(
            serde_json::json!("agent"),
        ))));
    }

    #[test]
    fn archive_human_actor_is_accepted() {
        let body = archive_body(Some(serde_json::json!("human")));
        assert!(parse_archive_decision(&body).is_ok());
    }

    #[test]
    fn archive_null_actor_is_rejected() {
        assert_validation(parse_archive_decision(&archive_body(Some(Value::Null))));
    }
}
