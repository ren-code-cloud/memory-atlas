//! Canonical catalog routes (incumbent parity with httpServer.ts):
//!
//!   POST /api/projects, GET /api/projects, GET /api/projects/:id
//!   POST /api/features
//!   POST /api/memories (human-origin create only)
//!   POST /api/memories/{memoryId}/lifecycle
//!   POST /api/memories/{memoryId}/reuse-feedback
//!   GET  /api/memories/{memoryId}/reuse-feedback
//!   POST /api/relationships (supersedes also retires the predecessor)
//!
//! Reads already covered by memory_read.rs (list/get/relationships/graph)
//! and search.rs are untouched.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use ma_application::identity::new_uuid7;
use serde_json::Value;

use crate::state::ApiState;
use crate::transport::{
    authorized_with_token, error_response, json_response, parse_json_body, with_security_headers,
    BoundaryError, RequestRejection,
};

pub fn catalog_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route("/api/projects", post(create_project).get(list_projects))
        .route("/api/projects/{projectId}", get(get_project))
        .route("/api/features", post(create_feature))
        .route("/api/memories", post(create_memory))
        .route("/api/memories/{memoryId}/lifecycle", post(apply_lifecycle))
        .route(
            "/api/memories/{memoryId}/reuse-feedback",
            post(submit_feedback).get(list_feedback),
        )
        .route("/api/relationships", post(create_relationship))
        .with_state(state)
}

// --- shared helpers ----------------------------------------------------------

fn unauthorized(state: &ApiState, headers: &HeaderMap) -> Option<Response> {
    match authorized_with_token(&state.api_token, headers) {
        Ok(()) => None,
        Err(rejection) => Some(*rejection),
    }
}

fn validation(message: &str) -> Response {
    error_response(StatusCode::BAD_REQUEST, "validation_failed", message)
}

fn not_found(message: &str) -> Response {
    error_response(StatusCode::NOT_FOUND, "not_found", message)
}

fn sql_error(error: &sqlx::Error) -> Response {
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
    }
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "Unexpected failure",
    )
}

fn require_object(value: &Value) -> Result<&serde_json::Map<String, Value>, RequestRejection> {
    value
        .as_object()
        .ok_or_else(|| Box::new(validation("body must be a JSON object")) as RequestRejection)
}

fn required_string(
    body: &serde_json::Map<String, Value>,
    name: &str,
    max: usize,
) -> Result<String, RequestRejection> {
    match body.get(name).and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() && raw.len() <= max => Ok(raw.to_owned()),
        _ => Err(Box::new(validation(&format!(
            "{name} must be a non-empty string"
        )))),
    }
}

fn parse_uuid_or_400(raw: &str) -> Result<sqlx::types::Uuid, RequestRejection> {
    sqlx::types::Uuid::parse_str(raw).map_err(|_| {
        Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "malformed_identifier",
            "A supplied identifier is invalid",
        ))
    })
}

fn parse_path_uuid(raw: &str, _name: &str) -> Result<String, RequestRejection> {
    if raw.len() == 36
        && raw.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_hexdigit() || (byte == b'-' && matches!(index, 8 | 13 | 18 | 23))
        })
    {
        Ok(raw.to_owned())
    } else {
        Err(Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "malformed_identifier",
            "A supplied identifier is invalid",
        )))
    }
}

/// Full canonical memory view (memory + tags + sources + features).
pub(crate) async fn memory_view_json(
    pool: &sqlx::PgPool,
    memory_id: &sqlx::types::Uuid,
) -> Result<Option<Value>, sqlx::Error> {
    let row =
        sqlx::query("SELECT *, confidence::text AS confidence_text FROM memories WHERE id = $1")
            .bind(*memory_id)
            .fetch_optional(pool)
            .await?;
    let Some(row) = row else { return Ok(None) };
    use sqlx::Row;
    let sources = sqlx::query(
        "SELECT id, kind, role, session_id, record_id, external_ref, excerpt, note \
         FROM memory_sources WHERE memory_id = $1 ORDER BY created_at",
    )
    .bind(*memory_id)
    .fetch_all(pool)
    .await?;
    let tags = sqlx::query(
        "SELECT t.name FROM tags t JOIN memory_tags mt ON mt.tag_id = t.id \
         WHERE mt.memory_id = $1 ORDER BY t.name",
    )
    .bind(*memory_id)
    .fetch_all(pool)
    .await?;
    let features = sqlx::query("SELECT feature_id FROM memory_features WHERE memory_id = $1")
        .bind(*memory_id)
        .fetch_all(pool)
        .await?;
    let project_id: Option<sqlx::types::Uuid> = row.try_get("project_id")?;
    let corpus: Option<String> = row.try_get::<Option<String>, _>("corpus").unwrap_or(None);
    let effective: Option<chrono::DateTime<chrono::Utc>> = row
        .try_get::<Option<chrono::DateTime<chrono::Utc>>, _>("knowledge_effective_at")
        .unwrap_or(None);
    let created: chrono::DateTime<chrono::Utc> = row.try_get("created_at")?;
    let updated: chrono::DateTime<chrono::Utc> = row.try_get("updated_at")?;
    let confidence_text: String = row
        .try_get::<String, _>("confidence_text")
        .unwrap_or_else(|_| "0".into());
    let sources_json: Vec<Value> = sources
        .iter()
        .filter_map(|source| {
            let sid: sqlx::types::Uuid = source.try_get("id").ok()?;
            let mut entry = serde_json::Map::new();
            entry.insert("id".into(), Value::String(sid.to_string()));
            entry.insert(
                "kind".into(),
                Value::String(source.try_get::<String, _>("kind").ok()?),
            );
            entry.insert(
                "role".into(),
                Value::String(source.try_get::<String, _>("role").ok()?),
            );
            if let Ok(Some(session)) = source.try_get::<Option<sqlx::types::Uuid>, _>("session_id")
            {
                entry.insert("sessionId".into(), Value::String(session.to_string()));
            }
            if let Ok(Some(record)) = source.try_get::<Option<sqlx::types::Uuid>, _>("record_id") {
                entry.insert("recordId".into(), Value::String(record.to_string()));
            }
            if let Ok(Some(external)) = source.try_get::<Option<String>, _>("external_ref") {
                entry.insert("externalRef".into(), Value::String(external));
            }
            if let Ok(Some(excerpt)) = source.try_get::<Option<String>, _>("excerpt") {
                entry.insert("excerpt".into(), Value::String(excerpt));
            }
            if let Ok(Some(note)) = source.try_get::<Option<String>, _>("note") {
                entry.insert("note".into(), Value::String(note));
            }
            Some(Value::Object(entry))
        })
        .collect();
    let mut memory = serde_json::Map::new();
    let id: sqlx::types::Uuid = row.try_get("id")?;
    memory.insert("id".into(), Value::String(id.to_string()));
    memory.insert(
        "type".into(),
        Value::String(row.try_get::<String, _>("type")?),
    );
    memory.insert(
        "scope".into(),
        Value::String(row.try_get::<String, _>("scope")?),
    );
    match project_id {
        Some(project) => {
            memory.insert("projectId".into(), Value::String(project.to_string()));
        }
        None => {
            memory.insert("projectId".into(), Value::Null);
        }
    }
    memory.insert(
        "featureIds".into(),
        Value::Array(
            features
                .iter()
                .filter_map(|row| {
                    row.try_get::<sqlx::types::Uuid, _>("feature_id")
                        .ok()
                        .map(|id| Value::String(id.to_string()))
                })
                .collect(),
        ),
    );
    memory.insert(
        "title".into(),
        Value::String(row.try_get::<String, _>("title")?),
    );
    memory.insert(
        "content".into(),
        Value::String(row.try_get::<String, _>("content")?),
    );
    memory.insert(
        "summary".into(),
        Value::String(row.try_get::<String, _>("summary")?),
    );
    memory.insert(
        "tags".into(),
        Value::Array(
            tags.iter()
                .filter_map(|row| row.try_get::<String, _>("name").ok().map(Value::String))
                .collect(),
        ),
    );
    memory.insert(
        "importance".into(),
        Value::String(row.try_get::<String, _>("importance")?),
    );
    let confidence = confidence_text
        .parse::<f64>()
        .ok()
        .and_then(serde_json::Number::from_f64)
        .unwrap_or(serde_json::Number::from(0));
    memory.insert("confidence".into(), Value::Number(confidence));
    memory.insert(
        "status".into(),
        Value::String(row.try_get::<String, _>("status")?),
    );
    memory.insert(
        "origin".into(),
        Value::String(
            row.try_get::<Option<String>, _>("origin")
                .unwrap_or(None)
                .unwrap_or_else(|| "human".into()),
        ),
    );
    if let Some(corpus) = corpus {
        memory.insert("corpus".into(), Value::String(corpus));
    }
    memory.insert("sources".into(), Value::Array(sources_json));
    memory.insert(
        "createdAt".into(),
        Value::String(created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    );
    memory.insert(
        "updatedAt".into(),
        Value::String(updated.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
    );
    if let Some(effective) = effective {
        memory.insert(
            "knowledgeEffectiveAt".into(),
            Value::String(effective.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
    }
    Ok(Some(Value::Object(memory)))
}

// --- projects & features -----------------------------------------------------

async fn create_project(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let outcome = handle_create_project(&state, &headers, &body).await;
    with_security_headers(outcome)
}

async fn handle_create_project(state: &ApiState, headers: &HeaderMap, body: &Bytes) -> Response {
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let body = match require_object(&value) {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let id = match body.get("id").and_then(Value::as_str) {
        Some(raw) => match parse_uuid_or_400(raw) {
            Ok(_) => raw.to_owned(),
            Err(response) => return *response,
        },
        None => {
            return validation("project.id must be a valid UUID");
        }
    };
    let name = match required_string(body, "name", 200) {
        Ok(name) => name,
        Err(response) => return *response,
    };
    let status = body
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("active");
    if !["active", "completed", "archived"].contains(&status) {
        return validation("project.status must be active, completed, or archived");
    }
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let created_at = body
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or("1970-01-01T00:00:00.000Z");
    let updated_at = body
        .get("updatedAt")
        .and_then(Value::as_str)
        .unwrap_or(created_at);
    let created = match parse_instant(created_at) {
        Some(instant) => instant,
        None => return validation("project.createdAt must be a valid ISO timestamp"),
    };
    let updated = match parse_instant(updated_at) {
        Some(instant) => instant,
        None => return validation("project.updatedAt must be a valid ISO timestamp"),
    };
    let result = sqlx::query(
        "INSERT INTO projects (id, name, description, status, created_at, updated_at) \
         VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(parse_uuid_or_400_ok(&id))
    .bind(&name)
    .bind(description)
    .bind(status)
    .bind(created)
    .bind(updated)
    .execute(&state.pool)
    .await;
    if let Err(error) = result {
        return sql_error(&error);
    }
    json_response(
        StatusCode::CREATED,
        &serde_json::json!({
            "id": id, "name": name,
            "description": body.get("description").cloned().unwrap_or(Value::Null),
            "status": status,
            "createdAt": created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            "updatedAt": updated.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        }),
    )
}

fn parse_uuid_or_400_ok(raw: &str) -> sqlx::types::Uuid {
    sqlx::types::Uuid::parse_str(raw).expect("validated uuid")
}

fn parse_instant(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|fixed| fixed.with_timezone(&chrono::Utc))
        .ok()
}

async fn list_projects(State(state): State<Arc<ApiState>>, headers: HeaderMap) -> Response {
    with_security_headers(handle_list_projects(&state, &headers).await)
}

async fn handle_list_projects(state: &ApiState, headers: &HeaderMap) -> Response {
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let rows = match sqlx::query("SELECT * FROM projects ORDER BY created_at")
        .fetch_all(&state.pool)
        .await
    {
        Ok(rows) => rows,
        Err(error) => return sql_error(&error),
    };
    let items: Vec<Value> = rows
        .iter()
        .filter_map(|row| {
            use sqlx::Row;
            let id: sqlx::types::Uuid = row.try_get("id").ok()?;
            let created: chrono::DateTime<chrono::Utc> = row.try_get("created_at").ok()?;
            let updated: chrono::DateTime<chrono::Utc> = row.try_get("updated_at").ok()?;
            Some(serde_json::json!({
                "id": id.to_string(),
                "name": row.try_get::<String, _>("name").ok()?,
                "description": row.try_get::<Option<String>, _>("description").ok()?,
                "status": row.try_get::<String, _>("status").ok()?,
                "createdAt": created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "updatedAt": updated.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            }))
        })
        .collect();
    json_response(StatusCode::OK, &items)
}

async fn get_project(
    State(state): State<Arc<ApiState>>,
    Path(project_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    with_security_headers(handle_get_project(&state, &project_id, &headers).await)
}

async fn handle_get_project(state: &ApiState, project_id: &str, headers: &HeaderMap) -> Response {
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let uuid = match parse_path_uuid(project_id, "projectId") {
        Ok(_) => parse_uuid_or_400_ok(project_id),
        Err(response) => return *response,
    };
    let row = match sqlx::query("SELECT * FROM projects WHERE id = $1")
        .bind(uuid)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(row) => row,
        Err(error) => return sql_error(&error),
    };
    match row {
        Some(row) => {
            use sqlx::Row;
            let created: chrono::DateTime<chrono::Utc> = row
                .try_get("created_at")
                .unwrap_or_else(|_| chrono::Utc::now());
            let updated: chrono::DateTime<chrono::Utc> = row
                .try_get("updated_at")
                .unwrap_or_else(|_| chrono::Utc::now());
            json_response(
                StatusCode::OK,
                &serde_json::json!({
                    "id": project_id,
                    "name": row.try_get::<String, _>("name").unwrap_or_default(),
                    "description": row.try_get::<Option<String>, _>("description").unwrap_or(None),
                    "status": row.try_get::<String, _>("status").unwrap_or_else(|_| "active".into()),
                    "createdAt": created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    "updatedAt": updated.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                }),
            )
        }
        None => not_found(&format!("Project \"{project_id}\" was not found")),
    }
}

async fn create_feature(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    with_security_headers(handle_create_feature(&state, &headers, &body).await)
}

async fn handle_create_feature(state: &ApiState, headers: &HeaderMap, body: &Bytes) -> Response {
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let body = match require_object(&value) {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let id = match body.get("id").and_then(Value::as_str) {
        Some(raw) => {
            if parse_uuid_or_400(raw).is_err() {
                return validation("feature.id must be a valid UUID");
            }
            raw.to_owned()
        }
        None => return validation("feature.id must be a valid UUID"),
    };
    let project_id = match body.get("projectId").and_then(Value::as_str) {
        Some(raw) => {
            if parse_uuid_or_400(raw).is_err() {
                return validation("feature.projectId must be a valid UUID");
            }
            raw.to_owned()
        }
        None => return validation("feature.projectId must be a valid UUID"),
    };
    let name = match required_string(body, "name", 200) {
        Ok(name) => name,
        Err(response) => return *response,
    };
    let status = body
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("active");
    if !["active", "completed", "archived"].contains(&status) {
        return validation("feature.status must be active, completed, or archived");
    }
    let result = sqlx::query(
        "INSERT INTO features (id, project_id, name, description, status) VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(parse_uuid_or_400_ok(&id))
    .bind(parse_uuid_or_400_ok(&project_id))
    .bind(&name)
    .bind(body.get("description").and_then(Value::as_str))
    .bind(status)
    .execute(&state.pool)
    .await;
    if let Err(error) = result {
        return sql_error(&error);
    }
    json_response(
        StatusCode::CREATED,
        &serde_json::json!({
            "id": id, "projectId": project_id, "name": name,
            "description": body.get("description").cloned().unwrap_or(Value::Null),
            "status": status,
        }),
    )
}

// --- direct human memory create (POST /api/memories) -------------------------

async fn create_memory(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    with_security_headers(handle_create_memory(&state, &headers, &body).await)
}

async fn handle_create_memory(state: &ApiState, headers: &HeaderMap, body: &Bytes) -> Response {
    use crate::transport::parse_memory;
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let raw = match value.as_object() {
        Some(_) => value.clone(),
        None => return validation("body must be a JSON object"),
    };
    // Incumbent contract: direct creation requires explicit human origin.
    if raw.get("origin").and_then(Value::as_str) != Some("human") {
        return error_response(
            StatusCode::FORBIDDEN,
            "forbidden",
            "Direct Memory creation requires explicit human origin",
        );
    }
    let proposal = match parse_memory(Some(&raw)) {
        Ok(proposal) => proposal,
        Err(error) => {
            return crate::transport::boundary_response(match error {
                BoundaryError::Validation(message) => BoundaryError::Validation(message),
                BoundaryError::MalformedIdentifier(message) => {
                    BoundaryError::MalformedIdentifier(message)
                }
            })
        }
    };
    if proposal.status != "active" {
        return validation("new Memory must have status active");
    }
    // Human direct create: full aggregate insert in one transaction.
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return sql_error(&error),
    };
    if let Err(response) = insert_memory_view(&mut tx, &proposal).await {
        return response;
    }
    if let Err(error) = tx.commit().await {
        return sql_error(&error);
    }
    match memory_view_json(&state.pool, &parse_uuid_or_400_ok(&proposal.id)).await {
        Ok(Some(view)) => json_response(StatusCode::CREATED, &view),
        Ok(None) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Unexpected failure",
        ),
        Err(error) => sql_error(&error),
    }
}

pub(crate) async fn insert_memory_view(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    proposal: &ma_application::memory::MemoryProposal,
) -> Result<(), Response> {
    use ma_application::memory::normalize_tag;
    let memory_id = parse_uuid_or_400(&proposal.id).map_err(|boxed| *boxed)?;
    let project_id = match proposal.project_id.as_deref() {
        Some(raw) => Some(parse_uuid_or_400(raw).map_err(|boxed| *boxed)?),
        None => None,
    };
    if proposal.scope == "project" && project_id.is_none() {
        return Err(validation(
            "Project-scoped memories require a primary project",
        ));
    }
    if proposal.scope == "global" && project_id.is_some() {
        return Err(validation("Global memories must not carry a projectId"));
    }
    let created = parse_instant(&proposal.created_at)
        .ok_or_else(|| validation("createdAt must be a valid ISO timestamp"))?;
    let updated = parse_instant(&proposal.updated_at)
        .ok_or_else(|| validation("updatedAt must be a valid ISO timestamp"))?;
    let effective = match proposal.knowledge_effective_at.as_deref() {
        Some(raw) => Some(
            parse_instant(raw)
                .ok_or_else(|| validation("knowledgeEffectiveAt must be a valid ISO timestamp"))?,
        ),
        None => None,
    };
    let confidence = proposal.confidence.as_f64().unwrap_or(0.0);
    if let Err(error) = sqlx::query(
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
    {
        return Err(sql_error(&error));
    }
    for source in &proposal.sources {
        insert_source_view(tx, &memory_id, source).await?;
    }
    if !proposal.tags.is_empty() {
        let mut seen = std::collections::HashSet::new();
        for tag in &proposal.tags {
            let normalized = normalize_tag(tag);
            if !seen.insert(normalized.clone()) {
                continue;
            }
            let tag_id: sqlx::types::Uuid = match sqlx::query(
                "INSERT INTO tags (id, name) VALUES ($1, $2) \
                 ON CONFLICT (name) DO UPDATE SET name = EXCLUDED.name RETURNING id",
            )
            .bind(sqlx::types::Uuid::from_u128(
                new_uuid7_u128().map_err(|boxed| *boxed)?,
            ))
            .bind(&normalized)
            .fetch_one(&mut **tx)
            .await
            {
                Ok(row) => {
                    use sqlx::Row;
                    match row.try_get("id") {
                        Ok(id) => id,
                        Err(error) => return Err(sql_error(&error)),
                    }
                }
                Err(error) => return Err(sql_error(&error)),
            };
            if let Err(error) =
                sqlx::query("INSERT INTO memory_tags (memory_id, tag_id) VALUES ($1, $2)")
                    .bind(memory_id)
                    .bind(tag_id)
                    .execute(&mut **tx)
                    .await
            {
                return Err(sql_error(&error));
            }
        }
    }
    for feature in &proposal.feature_ids {
        let feature_id = parse_uuid_or_400(feature).map_err(|boxed| *boxed)?;
        if let Err(error) =
            sqlx::query("INSERT INTO memory_features (memory_id, feature_id) VALUES ($1, $2)")
                .bind(memory_id)
                .bind(feature_id)
                .execute(&mut **tx)
                .await
        {
            return Err(sql_error(&error));
        }
    }
    Ok(())
}

fn new_uuid7_u128() -> Result<u128, RequestRejection> {
    let raw = new_uuid7().map_err(|_| Box::new(validation("failed to assign an identifier")))?;
    sqlx::types::Uuid::parse_str(&raw)
        .map(|id| id.as_u128())
        .map_err(|_| Box::new(validation("failed to assign an identifier")))
}

async fn insert_source_view(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    memory_id: &sqlx::types::Uuid,
    source: &ma_application::memory::MemorySource,
) -> Result<(), Response> {
    if source.kind == "raw_record" && (source.session_id.is_none() || source.record_id.is_none()) {
        return Err(validation(&format!(
            "raw_record source {} requires sessionId and recordId",
            source.id
        )));
    }
    if source.kind == "external" && source.external_ref.is_none() {
        return Err(validation(&format!(
            "external source {} requires externalRef",
            source.id
        )));
    }
    let session_id = match source.session_id.as_deref() {
        Some(raw) => Some(parse_uuid_or_400(raw).map_err(|boxed| *boxed)?),
        None => None,
    };
    let record_id = match source.record_id.as_deref() {
        Some(raw) => Some(parse_uuid_or_400(raw).map_err(|boxed| *boxed)?),
        None => None,
    };
    if let Err(error) = sqlx::query(
        "INSERT INTO memory_sources (id, memory_id, kind, role, session_id, record_id, external_ref, excerpt, note) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(parse_uuid_or_400(&source.id).map_err(|boxed| *boxed)?)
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
    {
        if let sqlx::Error::Database(db) = &error {
            if db.code().as_deref() == Some("23503") {
                return Err(validation(&format!(
                    "Source {} cites unknown session or record",
                    source.id
                )));
            }
        }
        return Err(sql_error(&error));
    }
    Ok(())
}

// --- lifecycle ----------------------------------------------------------------

const LIFECYCLE_TABLE: &[(&str, &[&str])] = &[
    ("active", &["superseded", "invalidated", "archived"]),
    ("superseded", &["archived", "active"]),
    ("invalidated", &["archived", "active"]),
    ("archived", &["active"]),
];

async fn apply_lifecycle(
    State(state): State<Arc<ApiState>>,
    Path(memory_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    with_security_headers(handle_lifecycle(&state, &memory_id, &headers, &body).await)
}

async fn handle_lifecycle(
    state: &ApiState,
    memory_id: &str,
    headers: &HeaderMap,
    body: &Bytes,
) -> Response {
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let uuid = match parse_path_uuid(memory_id, "memoryId") {
        Ok(_) => parse_uuid_or_400_ok(memory_id),
        Err(response) => return *response,
    };
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let body = match require_object(&value) {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let to = match body.get("to").and_then(Value::as_str) {
        Some(to) => to.to_owned(),
        None => return validation("to must be a memory lifecycle state"),
    };
    if !["active", "superseded", "invalidated", "archived"].contains(&to.as_str()) {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "illegal_transition",
            &format!("Unknown lifecycle state \"{to}\""),
        );
    }
    // Caller-asserted actor only. Requiring it explicitly creates no trusted identity and stops defaulting an absent actor to human.
    let actor = match body.get("actor").and_then(Value::as_str) {
        Some(actor) => actor,
        None => return validation("actor must be present and one of human, agent, or system"),
    };
    if actor != "human" && to == "active" {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "illegal_transition",
            "Only a human can restore a memory to active",
        );
    }
    if !["human", "agent", "system"].contains(&actor) {
        return validation("actor must be human, agent, or system");
    }
    let current: Option<String> = match sqlx::query("SELECT status FROM memories WHERE id = $1")
        .bind(uuid)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(Some(row)) => {
            use sqlx::Row;
            row.try_get("status").ok()
        }
        Ok(None) => return not_found(&format!("Memory \"{memory_id}\" was not found")),
        Err(error) => return sql_error(&error),
    };
    let Some(from) = current else {
        return not_found(&format!("Memory \"{memory_id}\" was not found"));
    };
    let allowed = LIFECYCLE_TABLE
        .iter()
        .find(|(state, _)| *state == from)
        .is_some_and(|(_, targets)| targets.contains(&to.as_str()));
    if !allowed {
        return error_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "illegal_transition",
            &format!("Transition {from} -> {to} is not defined by the lifecycle policy"),
        );
    }
    if let Err(error) =
        sqlx::query("UPDATE memories SET status = $2, updated_at = now() WHERE id = $1")
            .bind(uuid)
            .bind(&to)
            .execute(&state.pool)
            .await
    {
        return sql_error(&error);
    }
    match memory_view_json(&state.pool, &uuid).await {
        Ok(Some(view)) => json_response(StatusCode::OK, &view),
        Ok(None) => not_found(&format!("Memory \"{memory_id}\" was not found")),
        Err(error) => sql_error(&error),
    }
}

// --- reuse feedback ------------------------------------------------------------

async fn submit_feedback(
    State(state): State<Arc<ApiState>>,
    Path(memory_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    with_security_headers(handle_submit_feedback(&state, &memory_id, &headers, &body).await)
}

async fn handle_submit_feedback(
    state: &ApiState,
    memory_id: &str,
    headers: &HeaderMap,
    body: &Bytes,
) -> Response {
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let uuid = match parse_path_uuid(memory_id, "memoryId") {
        Ok(_) => parse_uuid_or_400_ok(memory_id),
        Err(response) => return *response,
    };
    let exists = match sqlx::query("SELECT id FROM memories WHERE id = $1")
        .bind(uuid)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(exists) => exists,
        Err(error) => return sql_error(&error),
    };
    if exists.is_none() {
        return not_found(&format!("Memory \"{memory_id}\" was not found"));
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let body = match require_object(&value) {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let session_id = match body.get("sessionId").and_then(Value::as_str) {
        Some(raw) => match parse_uuid_or_400(raw) {
            Ok(_) => raw.to_owned(),
            Err(_) => return validation("sessionId must be a valid UUID"),
        },
        None => return validation("sessionId must be a valid UUID"),
    };
    let outcome = match body.get("outcome").and_then(Value::as_str) {
        Some(outcome) => outcome.to_owned(),
        None => return validation("outcome is required"),
    };
    let reuse_action = match body.get("reuseAction").and_then(Value::as_str) {
        Some(action) => action.to_owned(),
        None => return validation("reuseAction is required"),
    };
    let actor = body.get("actor").and_then(Value::as_str).unwrap_or("human");
    if !["human", "agent", "system"].contains(&actor) {
        return validation("actor must be human, agent, or system");
    }
    let id = match new_uuid7() {
        Ok(id) => id,
        Err(_) => return validation("failed to assign an identifier"),
    };
    let row = sqlx::query(
        "INSERT INTO memory_reuse_feedback (id, memory_id, session_id, outcome, reuse_action, actor, note, applicability_status) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8) RETURNING created_at",
    )
    .bind(parse_uuid_or_400_ok(&id))
    .bind(uuid)
    .bind(parse_uuid_or_400_ok(&session_id))
    .bind(&outcome)
    .bind(&reuse_action)
    .bind(actor)
    .bind(body.get("note").and_then(Value::as_str))
    .bind(body.get("applicabilityStatus").and_then(Value::as_str))
    .fetch_optional(&state.pool)
    .await;
    match row {
        Ok(Some(row)) => {
            use sqlx::Row;
            let created: chrono::DateTime<chrono::Utc> = row
                .try_get("created_at")
                .unwrap_or_else(|_| chrono::Utc::now());
            json_response(
                StatusCode::CREATED,
                &serde_json::json!({
                    "id": id, "memoryId": memory_id, "sessionId": session_id,
                    "outcome": outcome, "reuseAction": reuse_action, "actor": actor,
                    "note": body.get("note").cloned().unwrap_or(Value::Null),
                    "applicabilityStatus": body.get("applicabilityStatus").cloned().unwrap_or(Value::Null),
                    "createdAt": created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                }),
            )
        }
        Ok(None) => error_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Unexpected failure",
        ),
        Err(error) => sql_error(&error),
    }
}

async fn list_feedback(
    State(state): State<Arc<ApiState>>,
    Path(memory_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    with_security_headers(handle_list_feedback(&state, &memory_id, &headers).await)
}

async fn handle_list_feedback(state: &ApiState, memory_id: &str, headers: &HeaderMap) -> Response {
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let uuid = match parse_path_uuid(memory_id, "memoryId") {
        Ok(_) => parse_uuid_or_400_ok(memory_id),
        Err(response) => return *response,
    };
    let rows = match sqlx::query(
        "SELECT * FROM memory_reuse_feedback WHERE memory_id = $1 ORDER BY created_at DESC",
    )
    .bind(uuid)
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(error) => return sql_error(&error),
    };
    let items: Vec<Value> = rows
        .iter()
        .filter_map(|row| {
            use sqlx::Row;
            let id: sqlx::types::Uuid = row.try_get("id").ok()?;
            let session: sqlx::types::Uuid = row.try_get("session_id").ok()?;
            let created: chrono::DateTime<chrono::Utc> = row.try_get("created_at").ok()?;
            Some(serde_json::json!({
                "id": id.to_string(),
                "memoryId": memory_id,
                "sessionId": session.to_string(),
                "outcome": row.try_get::<String, _>("outcome").ok()?,
                "reuseAction": row.try_get::<String, _>("reuse_action").ok()?,
                "actor": row.try_get::<String, _>("actor").ok()?,
                "note": row.try_get::<Option<String>, _>("note").ok()?,
                "applicabilityStatus": row.try_get::<Option<String>, _>("applicability_status").ok()?,
                "createdAt": created.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            }))
        })
        .collect();
    json_response(StatusCode::OK, &items)
}

// --- relationships ---------------------------------------------------------------

const RELATIONSHIP_TYPES: &[&str] = &[
    "part_of",
    "related_to",
    "depends_on",
    "caused_by",
    "solved_by",
    "supersedes",
    "contradicts",
    "similar_to",
    "references",
    "continued_from",
];

const SYMMETRIC_TYPES: &[&str] = &["related_to", "contradicts", "similar_to"];

async fn create_relationship(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    with_security_headers(handle_create_relationship(&state, &headers, &body).await)
}

async fn handle_create_relationship(
    state: &ApiState,
    headers: &HeaderMap,
    body: &Bytes,
) -> Response {
    if let Some(rejection) = unauthorized(state, headers) {
        return rejection;
    }
    let value = match parse_json_body(headers, body) {
        Ok(value) => value,
        Err(rejection) => return *rejection,
    };
    let body = match require_object(&value) {
        Ok(body) => body,
        Err(response) => return *response,
    };
    let id = match body.get("id").and_then(Value::as_str) {
        Some(raw) => {
            if parse_uuid_or_400(raw).is_err() {
                return validation("relationship.id must be a valid UUID");
            }
            raw.to_owned()
        }
        None => return validation("relationship.id must be a valid UUID"),
    };
    let rel_type = match body.get("type").and_then(Value::as_str) {
        Some(kind) if RELATIONSHIP_TYPES.contains(&kind) => kind.to_owned(),
        _ => return validation("relationship.type is not a known relationship type"),
    };
    let source = match body.get("sourceMemoryId").and_then(Value::as_str) {
        Some(raw) => {
            if parse_uuid_or_400(raw).is_err() {
                return validation("sourceMemoryId must be a valid UUID");
            }
            raw.to_owned()
        }
        None => return validation("sourceMemoryId must be a valid UUID"),
    };
    let target = match body.get("targetMemoryId").and_then(Value::as_str) {
        Some(raw) => {
            if parse_uuid_or_400(raw).is_err() {
                return validation("targetMemoryId must be a valid UUID");
            }
            raw.to_owned()
        }
        None => return validation("targetMemoryId must be a valid UUID"),
    };
    let origin = match body.get("origin").and_then(Value::as_str) {
        Some(origin) if ["human", "ai_suggested", "system"].contains(&origin) => origin.to_owned(),
        _ => return validation("relationship.origin must be human, ai_suggested, or system"),
    };
    // Retiring a predecessor requires an explicit human origin assertion.
    if rel_type == "supersedes" && origin != "human" {
        return validation("supersedence requires explicit human origin");
    }
    let confidence = body
        .get("confidence")
        .and_then(Value::as_f64)
        .unwrap_or(0.5);
    if !(0.0..=1.0).contains(&confidence) {
        return validation("relationship.confidence must be between 0 and 1");
    }
    let (source_id, target_id) = if SYMMETRIC_TYPES.contains(&rel_type.as_str()) && source > target
    {
        (target.clone(), source.clone())
    } else {
        (source.clone(), target.clone())
    };
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return sql_error(&error),
    };
    for memory in [&source_id, &target_id] {
        let exists = sqlx::query("SELECT id FROM memories WHERE id = $1")
            .bind(parse_uuid_or_400_ok(memory))
            .fetch_optional(&mut *tx)
            .await;
        match exists {
            Ok(Some(_)) => {}
            Ok(None) => {
                return not_found(&format!("Memory \"{memory}\" was not found"));
            }
            Err(error) => return sql_error(&error),
        }
    }
    let created_at = chrono::Utc::now();
    if let Err(error) = sqlx::query(
        "INSERT INTO memory_relationships (id, source_memory_id, target_memory_id, type, origin, confidence, note, created_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(parse_uuid_or_400_ok(&id))
    .bind(parse_uuid_or_400_ok(&source_id))
    .bind(parse_uuid_or_400_ok(&target_id))
    .bind(&rel_type)
    .bind(&origin)
    .bind(confidence)
    .bind(body.get("note").and_then(Value::as_str))
    .bind(created_at)
    .execute(&mut *tx)
    .await
    {
        return sql_error(&error);
    }
    // Supersedence retires the predecessor as the incumbent lifecycle does.
    if rel_type == "supersedes" {
        if let Err(error) = sqlx::query(
            "UPDATE memories SET status = 'superseded', updated_at = now() WHERE id = $1 AND status = 'active'",
        )
        .bind(parse_uuid_or_400_ok(&target_id))
        .execute(&mut *tx)
        .await
        {
            return sql_error(&error);
        }
    }
    if let Err(error) = tx.commit().await {
        return sql_error(&error);
    }
    json_response(
        StatusCode::CREATED,
        &serde_json::json!({
            "id": id, "type": rel_type,
            "sourceMemoryId": source_id, "targetMemoryId": target_id,
            "origin": origin, "confidence": confidence,
            "note": body.get("note").cloned().unwrap_or(Value::Null),
            "createdAt": created_at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        }),
    )
}
