//! Read-only knowledge-graph snapshot (frontend parity for the traversal
//! surface; derived analysis sections are honestly empty):
//!
//!   GET /api/knowledge-graph/{memoryId}?depth&maxNodes&maxEdges&maxPaths&corpus&includeSessions
//!
//! Scope is taken from the seed memory itself (never caller input).
//! Nodes/edges/paths come from a bounded BFS over stored relationships;
//! contradictions/clusters/dependencies/patterns are returned empty with
//! epistemicStatus 'unknown' because the deterministic AI enrichment layer
//! has not been ported to Rust yet (documented, not silent).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use axum::routing::get;
use axum::Router;
use serde::Deserialize;
use serde_json::Value;

use crate::catalog::memory_view_json;
use crate::state::ApiState;
use crate::transport::{
    authorized_with_token, error_response, json_response, with_security_headers,
};

pub fn knowledge_router(state: Arc<ApiState>) -> Router {
    Router::new()
        .route("/api/knowledge-graph/{memoryId}", get(snapshot))
        .with_state(state)
}

#[derive(Deserialize)]
struct SnapshotQuery {
    depth: Option<String>,
    #[serde(rename = "maxNodes")]
    max_nodes: Option<String>,
    #[serde(rename = "maxEdges")]
    max_edges: Option<String>,
    #[serde(rename = "maxPaths")]
    max_paths: Option<String>,
    corpus: Option<String>,
    #[serde(rename = "includeSessions")]
    include_sessions: Option<String>,
}

async fn snapshot(
    State(state): State<Arc<ApiState>>,
    Path(memory_id): Path<String>,
    Query(query): Query<SnapshotQuery>,
    headers: HeaderMap,
) -> Response {
    with_security_headers(handle_snapshot(&state, &memory_id, &query, &headers).await)
}

async fn handle_snapshot(
    state: &ApiState,
    memory_id: &str,
    query: &SnapshotQuery,
    headers: &HeaderMap,
) -> Response {
    if let Err(rejection) = authorized_with_token(&state.api_token, headers) {
        return *rejection;
    }
    if !is_uuid(memory_id) {
        return error_response(
            StatusCode::BAD_REQUEST,
            "malformed_identifier",
            "A supplied identifier is invalid",
        );
    }
    for (name, raw) in [
        ("depth", query.depth.as_deref()),
        ("maxNodes", query.max_nodes.as_deref()),
        ("maxEdges", query.max_edges.as_deref()),
        ("maxPaths", query.max_paths.as_deref()),
    ] {
        if let Some(raw) = raw {
            if raw.parse::<i64>().is_err() {
                return error_response(
                    StatusCode::BAD_REQUEST,
                    "validation_failed",
                    &format!("{name} must be an integer"),
                );
            }
        }
    }
    if let Some(corpus) = query.corpus.as_deref() {
        if !["canonical", "fixture", "all"].contains(&corpus) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "corpus must be canonical, fixture, or all",
            );
        }
    }
    if let Some(include) = query.include_sessions.as_deref() {
        if !["true", "false"].contains(&include) {
            return error_response(
                StatusCode::BAD_REQUEST,
                "validation_failed",
                "includeSessions must be true or false",
            );
        }
    }
    let depth = query
        .depth
        .as_deref()
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(2)
        .min(3);
    let max_nodes = query
        .max_nodes
        .as_deref()
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(200)
        .clamp(1, 200);
    let max_edges = query
        .max_edges
        .as_deref()
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(400)
        .clamp(1, 400);
    let _max_paths = query
        .max_paths
        .as_deref()
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(200)
        .clamp(1, 200);

    let seed_uuid = parse_uuid(memory_id);
    let seed_row = match sqlx::query("SELECT project_id FROM memories WHERE id = $1")
        .bind(seed_uuid)
        .fetch_optional(&state.pool)
        .await
    {
        Ok(row) => row,
        Err(error) => return sql_error(&error),
    };
    let Some(seed_row) = seed_row else {
        return error_response(StatusCode::NOT_FOUND, "not_found", "Memory was not found");
    };
    use sqlx::Row;
    let project_id: Option<sqlx::types::Uuid> = seed_row.try_get("project_id").unwrap_or(None);

    // Bounded BFS over stored relationships.
    let mut visited: HashSet<String> = HashSet::from([memory_id.to_owned()]);
    let mut order: Vec<String> = vec![memory_id.to_owned()];
    let mut edges: Vec<Value> = Vec::new();
    let mut queue: VecDeque<(String, usize)> = VecDeque::from([(memory_id.to_owned(), 0)]);
    let mut omitted = 0usize;
    let mut truncated = false;
    while let Some((current, current_depth)) = queue.pop_front() {
        if current_depth >= depth {
            continue;
        }
        let current_uuid = parse_uuid(&current);
        let rows = match sqlx::query(
            "SELECT id, source_memory_id, target_memory_id, type, origin, confidence, note, created_at \
             FROM memory_relationships WHERE source_memory_id = $1 OR target_memory_id = $1",
        )
        .bind(current_uuid)
        .fetch_all(&state.pool)
        .await
        {
            Ok(rows) => rows,
            Err(error) => return sql_error(&error),
        };
        for row in rows {
            if edges.len() >= max_edges {
                truncated = true;
                break;
            }
            let source: sqlx::types::Uuid = match row.try_get("source_memory_id") {
                Ok(id) => id,
                Err(_) => continue,
            };
            let target: sqlx::types::Uuid = match row.try_get("target_memory_id") {
                Ok(id) => id,
                Err(_) => continue,
            };
            let edge_id: sqlx::types::Uuid = match row.try_get("id") {
                Ok(id) => id,
                Err(_) => continue,
            };
            let kind: String = row.try_get("type").unwrap_or_else(|_| "related_to".into());
            let origin: String = row.try_get("origin").unwrap_or_else(|_| "human".into());
            let _created: chrono::DateTime<chrono::Utc> = row
                .try_get("created_at")
                .unwrap_or_else(|_| chrono::Utc::now());
            edges.push(serde_json::json!({
                "id": edge_id.to_string(),
                "fromId": source.to_string(),
                "toId": target.to_string(),
                "edgeType": kind,
                "origin": "stored_relationship",
                "relationshipOrigin": origin,
                "direction": if ["related_to", "contradicts", "similar_to"].contains(&kind.as_str()) { "symmetric" } else { "directional" },
                "epistemicStatus": "observed",
                "explanation": format!("Stored {kind} relationship"),
                "evidence": [],
            }));
            for neighbor in [source.to_string(), target.to_string()] {
                if !visited.contains(&neighbor) {
                    if order.len() >= max_nodes {
                        omitted += 1;
                        truncated = true;
                        continue;
                    }
                    visited.insert(neighbor.clone());
                    order.push(neighbor.clone());
                    queue.push_back((neighbor, current_depth + 1));
                }
            }
        }
        if truncated {
            break;
        }
    }

    let mut nodes = Vec::new();
    for id in &order {
        let uuid = parse_uuid(id);
        let view = match memory_view_json(&state.pool, &uuid).await {
            Ok(Some(view)) => view,
            _ => continue,
        };
        let mut provenance_sessions = HashSet::new();
        if let Some(sources) = view.get("sources").and_then(Value::as_array) {
            for source in sources {
                if let Some(session) = source.get("sessionId").and_then(Value::as_str) {
                    provenance_sessions.insert(session.to_owned());
                }
            }
        }
        nodes.push(serde_json::json!({
            "id": id,
            "nodeType": "memory",
            "title": view.get("title").cloned().unwrap_or(Value::String(String::new())),
            "summary": view.get("summary").cloned().unwrap_or(Value::String(String::new())),
            "status": view.get("status").cloned().unwrap_or(Value::String("active".into())),
            "projectId": view.get("projectId").cloned().unwrap_or(Value::Null),
            "corpus": view.get("corpus").cloned().unwrap_or(Value::String("canonical".into())),
            "provenance": {
                "sourceCount": view.get("sources").and_then(Value::as_array).map(Vec::len).unwrap_or(0),
                "sessionIds": provenance_sessions.into_iter().collect::<Vec<_>>(),
            },
        }));
    }

    let paths = paths_for(&order, &edges);
    let generated_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let corpus = query.corpus.clone().unwrap_or_else(|| "canonical".into());
    json_response(
        StatusCode::OK,
        &serde_json::json!({
            "generatedAt": generated_at,
            "seedIds": [memory_id],
            "scope": { "projectId": project_id.map(|id| id.to_string()), "corpus": corpus },
            "traversal": {
                "seedIds": [memory_id],
                "nodes": nodes,
                "edges": edges,
                "paths": paths,
                "depth": depth,
                "omittedNodes": omitted,
                "truncated": truncated,
                "limits": { "maxDepth": 3, "maxNodes": max_nodes, "maxEdges": max_edges, "maxPaths": 200 },
                "epistemicStatus": "observed",
            },
            "lineage": [],
            "contradictions": {
                "nodes": [], "conflictEdges": [], "unresolvedCount": 0,
                "projects": [], "propagation": "direct_only",
                "explanation": "Deterministic contradiction analysis has not been ported to Rust yet.",
            },
            "clusters": [],
            "dependencies": [],
            "patterns": [],
            "statistics": {
                "seedCount": 1,
                "nodesVisited": order.len(),
                "edgesVisited": edges.len(),
                "pathCount": paths_len(&order),
                "omittedNodes": omitted,
                "queries": 1,
            },
            "limits": { "maxDepth": 3, "maxNodes": max_nodes, "maxEdges": max_edges, "maxPaths": 200 },
            "governance": "Rust canonical read path; derived sections pending AI enrichment port.",
        }),
    )
}

fn paths_for(order: &[String], edges: &[Value]) -> Vec<Value> {
    let mut adjacency: HashMap<&str, Vec<(&str, &str, &str)>> = HashMap::new();
    for edge in edges {
        let (Some(from), Some(to), Some(id), Some(kind)) = (
            edge.get("fromId").and_then(Value::as_str),
            edge.get("toId").and_then(Value::as_str),
            edge.get("id").and_then(Value::as_str),
            edge.get("edgeType").and_then(Value::as_str),
        ) else {
            continue;
        };
        adjacency.entry(from).or_default().push((to, id, kind));
    }
    let mut paths = Vec::new();
    for target in order.iter().skip(1).take(20) {
        if let Some(neighbors) = adjacency.get(target.as_str()) {
            let _ = neighbors;
        }
        // Direct-edge paths from the seed only (bounded, honest).
        if let Some(adjacent) = order.first().and_then(|seed| adjacency.get(seed.as_str())) {
            for (to, edge_id, kind) in adjacent {
                if *to == target.as_str() {
                    paths.push(serde_json::json!({
                        "toId": target,
                        "depth": 1,
                        "steps": [{ "edgeId": edge_id, "edgeType": kind, "origin": "stored_relationship", "explanation": format!("Stored {kind} relationship") }],
                        "summary": format!("Direct {kind} edge to {target}"),
                    }));
                    break;
                }
            }
        }
    }
    paths
}

fn paths_len(order: &[String]) -> usize {
    order.len().saturating_sub(1).min(20)
}

fn parse_uuid(raw: &str) -> sqlx::types::Uuid {
    sqlx::types::Uuid::parse_str(raw).expect("validated uuid")
}

fn is_uuid(raw: &str) -> bool {
    raw.len() == 36
        && raw.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_hexdigit() || (byte == b'-' && matches!(index, 8 | 13 | 18 | 23))
        })
}

fn sql_error(_error: &sqlx::Error) -> Response {
    error_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "Unexpected failure",
    )
}
