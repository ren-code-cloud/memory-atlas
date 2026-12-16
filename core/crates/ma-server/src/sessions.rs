//! Session archive routes (incumbent parity for the deterministic paths):
//!
//!   POST /api/sessions                 (201|400|409)
//!   GET  /api/sessions?limit=          (200)
//!   GET  /api/sessions/{sessionId}      (200|400|404)
//!
//! AI-transient analysis routes (understanding/extract/understand/
//! understand-range/preview/reconstruction/evolution) require the Python AI
//! orchestration port and are documented in ai_fallback.rs, not here.

use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde::Deserialize;
use serde_json::Value;

use crate::state::ApiState;
use crate::transport::{
    authorized_with_token, error_response, json_response, parse_json_body, with_security_headers,
};

pub fn sessions_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route("/api/sessions", post(ingest_session).get(list_sessions))
        .route("/api/sessions/{sessionId}", get(get_session))
        .with_state(state)
}

#[derive(Deserialize)]
struct SessionListQuery {
    limit: Option<String>,
}

async fn ingest_session(
    State(state): State<Arc<ApiState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    with_security_headers(handle_ingest(&state, &headers, &body).await)
}

async fn handle_ingest(state: &ApiState, headers: &HeaderMap, body: &Bytes) -> Response {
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
    let session = match root.get("session").and_then(Value::as_object) {
        Some(session) => session,
        None => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "session is required",
            )
        }
    };
    let id = match session.get("id").and_then(Value::as_str) {
        Some(raw) if is_uuid(raw) => raw.to_owned(),
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "session.id must be a valid UUID",
            )
        }
    };
    let title = match session.get("title").and_then(Value::as_str) {
        Some(raw) if !raw.trim().is_empty() && raw.len() <= 500 => raw.to_owned(),
        _ => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "session.title must be a non-empty string",
            )
        }
    };
    let kind = session
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("coding_agent");
    if ![
        "chat",
        "coding_agent",
        "research",
        "planning",
        "manual_note",
    ]
    .contains(&kind)
    {
        return error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "session.kind is not a known session kind",
        );
    }
    let project_id = match session.get("projectId").and_then(Value::as_str) {
        Some(raw) => {
            if !is_uuid(raw) {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "validation_failed",
                    "session.projectId must be a valid UUID",
                );
            }
            Some(raw.to_owned())
        }
        None => None,
    };
    let started_at = session
        .get("startedAt")
        .and_then(Value::as_str)
        .unwrap_or("1970-01-01T00:00:00.000Z");
    let started = match parse_instant(started_at) {
        Some(instant) => instant,
        None => {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "session.startedAt must be a valid ISO timestamp",
            )
        }
    };
    let ended = match session.get("endedAt").and_then(Value::as_str) {
        Some(raw) => match parse_instant(raw) {
            Some(instant) => Some(instant),
            None => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "validation_failed",
                    "session.endedAt must be a valid ISO timestamp",
                )
            }
        },
        None => None,
    };
    let records = match root.get("records").and_then(Value::as_array) {
        Some(records) => records.clone(),
        None => Vec::new(),
    };
    if records.len() > 10_000 {
        return error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "records must be an array with at most 10000 entries",
        );
    }
    let mut tx = match state.pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return sql_error(&error),
    };
    if let Err(response) = insert_session(
        &mut tx,
        &id,
        project_id.as_deref(),
        &title,
        kind,
        started,
        ended,
        session.get("understandingStatus").and_then(Value::as_str),
        session.get("summary").and_then(Value::as_str),
        session.get("originTool").and_then(Value::as_str),
    )
    .await
    {
        return response;
    }
    let mut ingested = 0usize;
    for record in &records {
        match insert_record(&mut tx, &id, record).await {
            Ok(()) => ingested += 1,
            Err(response) => return response,
        }
    }
    if let Err(error) = tx.commit().await {
        return sql_error(&error);
    }
    json_response(
        StatusCode::CREATED,
        &serde_json::json!({ "session": { "id": id }, "ingestedCount": ingested }),
    )
}

#[allow(clippy::too_many_arguments)]
async fn insert_session(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: &str,
    project_id: Option<&str>,
    title: &str,
    kind: &str,
    started: chrono::DateTime<chrono::Utc>,
    ended: Option<chrono::DateTime<chrono::Utc>>,
    understanding_status: Option<&str>,
    summary: Option<&str>,
    origin_tool: Option<&str>,
) -> Result<(), Response> {
    let status = understanding_status.unwrap_or("pending");
    if !["pending", "understood", "failed"].contains(&status) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "session.understandingStatus is not a known status",
        ));
    }
    let project_uuid = match project_id {
        Some(raw) => Some(parse_uuid(raw).map_err(|boxed| *boxed)?),
        None => None,
    };
    if let Err(error) = sqlx::query(
        "INSERT INTO sessions (id, project_id, title, kind, started_at, ended_at, understanding_status, summary, origin_tool) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(parse_uuid(id).map_err(|boxed| *boxed)?)
    .bind(project_uuid)
    .bind(title)
    .bind(kind)
    .bind(started)
    .bind(ended)
    .bind(status)
    .bind(summary)
    .bind(origin_tool)
    .execute(&mut **tx)
    .await
    {
        return Err(sql_error(&error));
    }
    Ok(())
}

async fn insert_record(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    session_id: &str,
    record: &Value,
) -> Result<(), Response> {
    let entry = record.as_object().ok_or_else(|| {
        error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "records must be raw record objects",
        )
    })?;
    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|raw| is_uuid(raw))
        .ok_or_else(|| {
            error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "record.id must be a valid UUID",
            )
        })?;
    let sequence = entry
        .get("sequence")
        .and_then(Value::as_i64)
        .filter(|sequence| *sequence >= 0)
        .ok_or_else(|| {
            error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "record.sequence must be a non-negative integer",
            )
        })?;
    let kind = entry
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("message");
    if ![
        "message",
        "tool_output",
        "work_event",
        "file_change",
        "note",
    ]
    .contains(&kind)
    {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "record.kind is not a known record kind",
        ));
    }
    let author = entry
        .get("author")
        .and_then(Value::as_str)
        .unwrap_or("human");
    if !["human", "agent", "tool", "system"].contains(&author) {
        return Err(error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "record.author is not a known author",
        ));
    }
    let content = entry.get("content").and_then(Value::as_str).unwrap_or("");
    let occurred = entry
        .get("occurredAt")
        .and_then(Value::as_str)
        .unwrap_or("1970-01-01T00:00:00.000Z");
    let occurred_at = parse_instant(occurred).ok_or_else(|| {
        error_response(
            StatusCode::BAD_REQUEST,
            "validation_failed",
            "record.occurredAt must be a valid ISO timestamp",
        )
    })?;
    if let Err(error) = sqlx::query(
        "INSERT INTO raw_records (id, session_id, sequence, kind, author, content, occurred_at) \
         VALUES ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(parse_uuid(id).map_err(|boxed| *boxed)?)
    .bind(parse_uuid(session_id).map_err(|boxed| *boxed)?)
    .bind(sequence as i32)
    .bind(kind)
    .bind(author)
    .bind(content)
    .bind(occurred_at)
    .execute(&mut **tx)
    .await
    {
        return Err(sql_error(&error));
    }
    Ok(())
}

fn parse_uuid(raw: &str) -> Result<sqlx::types::Uuid, crate::transport::RequestRejection> {
    sqlx::types::Uuid::parse_str(raw).map_err(|_| {
        Box::new(error_response(
            StatusCode::BAD_REQUEST,
            "malformed_identifier",
            "A supplied identifier is invalid",
        ))
    })
}

fn parse_instant(raw: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|fixed| fixed.with_timezone(&chrono::Utc))
        .ok()
}

fn is_uuid(raw: &str) -> bool {
    raw.len() == 36
        && raw.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_hexdigit() || (byte == b'-' && matches!(index, 8 | 13 | 18 | 23))
        })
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

async fn list_sessions(
    State(state): State<Arc<ApiState>>,
    Query(query): Query<SessionListQuery>,
    headers: HeaderMap,
) -> Response {
    with_security_headers(handle_list(&state, &query, &headers).await)
}

async fn handle_list(state: &ApiState, query: &SessionListQuery, headers: &HeaderMap) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    let limit = match query.limit.as_deref() {
        None => 50,
        Some(raw) => match raw.parse::<i64>() {
            Ok(value) if (1..=200).contains(&value) => value,
            _ => {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "validation_failed",
                    "limit must be an integer between 1 and 200",
                )
            }
        },
    };
    let rows = match sqlx::query(
        "SELECT s.*, (SELECT count(*) FROM raw_records r WHERE r.session_id = s.id) AS record_count \
         FROM sessions s ORDER BY s.started_at DESC LIMIT $1",
    )
    .bind(limit)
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
            let project: Option<sqlx::types::Uuid> = row.try_get("project_id").ok()?;
            let started: chrono::DateTime<chrono::Utc> = row.try_get("started_at").ok()?;
            let ended: Option<chrono::DateTime<chrono::Utc>> =
                row.try_get("ended_at").ok()?;
            let count: i64 = row.try_get("record_count").unwrap_or(0);
            Some(serde_json::json!({
                "id": id.to_string(),
                "title": row.try_get::<String, _>("title").ok()?,
                "kind": row.try_get::<String, _>("kind").ok()?,
                "originTool": row.try_get::<Option<String>, _>("origin_tool").ok()?,
                "understandingStatus": row.try_get::<String, _>("understanding_status").ok()?,
                "projectId": project.map(|id| id.to_string()),
                "startedAt": started.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "endedAt": ended.map(|instant| instant.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
                "recordCount": count,
            }))
        })
        .collect();
    json_response(StatusCode::OK, &items)
}

async fn get_session(
    State(state): State<Arc<ApiState>>,
    Path(session_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    with_security_headers(handle_get(&state, &session_id, &headers).await)
}

async fn handle_get(state: &ApiState, session_id: &str, headers: &HeaderMap) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    if !is_uuid(session_id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "malformed_identifier",
            "A supplied identifier is invalid",
        );
    }
    let uuid = parse_uuid(session_id).expect("validated uuid");
    let session = match sqlx::query("SELECT * FROM sessions WHERE id = $1")
        .bind(uuid)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(session) => session,
        Err(error) => return sql_error(&error),
    };
    let Some(session) = session else {
        return error_response(
            StatusCode::NOT_FOUND,
            "not_found",
            &format!("Session \"{session_id}\" was not found"),
        );
    };
    let records =
        match sqlx::query("SELECT * FROM raw_records WHERE session_id = $1 ORDER BY sequence ASC")
            .bind(uuid)
            .fetch_all(&state.pool)
            .await
        {
            Ok(records) => records,
            Err(error) => return sql_error(&error),
        };
    use sqlx::Row;
    let project: Option<sqlx::types::Uuid> = session.try_get("project_id").unwrap_or(None);
    let started: chrono::DateTime<chrono::Utc> = session
        .try_get("started_at")
        .unwrap_or_else(|_| chrono::Utc::now());
    let ended: Option<chrono::DateTime<chrono::Utc>> = session.try_get("ended_at").unwrap_or(None);
    let items: Vec<Value> = records
        .iter()
        .filter_map(|row| {
            let id: sqlx::types::Uuid = row.try_get("id").ok()?;
            let occurred: chrono::DateTime<chrono::Utc> = row.try_get("occurred_at").ok()?;
            Some(serde_json::json!({
                "id": id.to_string(),
                "sessionId": session_id,
                "sequence": row.try_get::<i32, _>("sequence").ok()?,
                "kind": row.try_get::<String, _>("kind").ok()?,
                "author": row.try_get::<String, _>("author").ok()?,
                "content": row.try_get::<String, _>("content").ok()?,
                "occurredAt": occurred.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            }))
        })
        .collect();
    json_response(
        StatusCode::OK,
        &serde_json::json!({
            "session": {
                "id": session_id,
                "projectId": project.map(|id| id.to_string()),
                "title": session.try_get::<String, _>("title").unwrap_or_default(),
                "kind": session.try_get::<String, _>("kind").unwrap_or_else(|_| "coding_agent".into()),
                "startedAt": started.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                "endedAt": ended.map(|instant| instant.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
                "understandingStatus": session.try_get::<String, _>("understanding_status").unwrap_or_else(|_| "pending".into()),
                "summary": session.try_get::<Option<String>, _>("summary").unwrap_or(None),
                "originTool": session.try_get::<Option<String>, _>("origin_tool").unwrap_or(None),
            },
            "records": items,
        }),
    )
}
