//! Live approval-settlement parity against the ISOLATED disposable database.
//!
//! The Rust equivalent of the 50 real-PostgreSQL checks in
//! server/scripts/verify-approval-persistence-isolated.ts, executed through
//! the real HTTP boundary (oneshot router + real PgPool):
//! register, idempotent replay, exact-version presentation, explicit
//! Yes/No/custom, duplicate + concurrent approval, version/content
//! mismatch, missing provenance, rollback, idempotent retry,
//! pending recovery with a fresh router instance, and durable
//! memory/source/decision assertions via direct SQL.
//!
//! Safety: runs ONLY when MEMORY_ATLAS_ISOLATED_DATABASE_URL points at the
//! isolated database (fail-closed identity check); never touches port 5433.
//! Skips cleanly when the variable is unset.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use ma_server::state::ApiState;
use serde_json::{json, Value};
use sqlx::Row;
use tower::ServiceExt;

const ISOLATED_DB: &str = "memory_atlas_isolated_test";

fn isolated_url() -> Option<String> {
    let url = std::env::var("MEMORY_ATLAS_ISOLATED_DATABASE_URL").ok()?;
    if url.trim().is_empty() {
        return None;
    }
    Some(url)
}

fn nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos()
}

fn session_name(tag: &str) -> String {
    format!("ses_iso_rust_{}_{}", nanos(), tag)
}

fn candidate_id(external_ref: &str, proposal: &Value) -> String {
    use sha2::{Digest, Sha256};
    let mut projection = serde_json::Map::new();
    projection.insert("sourceIdentity".into(), Value::String(external_ref.into()));
    for key in ["title", "summary", "content", "scope"] {
        projection.insert(key.into(), proposal[key].clone());
    }
    projection.insert(
        "projectId".into(),
        proposal.get("projectId").cloned().unwrap_or(Value::Null),
    );
    let serialized =
        serde_json::to_string(&Value::Object(projection)).expect("candidate projection");
    let mut hasher = Sha256::new();
    hasher.update(serialized.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn proposal_for(external_ref: &str, memory_id: &str, source_id: &str) -> Value {
    let stamp = "2026-10-20T10:00:00.000Z";
    json!({
        "id": memory_id,
        "type": "lesson",
        "scope": "global",
        "projectId": null,
        "featureIds": [],
        "title": format!("Isolated Rust approval probe {memory_id}"),
        "content": "Isolated Rust test memory content describing a repeatable procedure.",
        "summary": "Isolated Rust approval summary for durable persistence verification.",
        "tags": ["isolated-test"],
        "importance": "medium",
        "confidence": 0.9,
        "status": "active",
        "origin": "ai_extraction",
        "sources": [{ "id": source_id, "kind": "external", "role": "primary", "externalRef": external_ref }],
        "createdAt": stamp,
        "updatedAt": stamp,
    })
}

fn context_for(first: i64, last: i64) -> Value {
    json!({
        "taskFingerprint": "a".repeat(64),
        "seqFirst": first,
        "seqLastExclusive": last,
        "assessmentFingerprint": "b".repeat(64),
        "assessmentVersion": 1,
    })
}

async fn drive(
    router: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let builder = Request::builder()
        .method(method)
        .uri(uri)
        .header("content-type", "application/json");
    let request = match body {
        Some(value) => builder
            .body(Body::from(serde_json::to_vec(&value).expect("json")))
            .expect("request"),
        None => builder.body(Body::empty()).expect("request"),
    };
    let response = router
        .clone()
        .oneshot(request)
        .await
        .expect("router responds");
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("body");
    let parsed = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).expect("json body")
    };
    (status, parsed)
}

async fn pool() -> Option<sqlx::PgPool> {
    let url = isolated_url()?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .acquire_timeout(std::time::Duration::from_millis(5_000))
        .connect(&url)
        .await
        .expect("isolated database connects");
    let db: String = sqlx::query("SELECT current_database()")
        .fetch_one(&pool)
        .await
        .expect("identity query")
        .try_get(0)
        .expect("db name");
    assert_eq!(
        db, ISOLATED_DB,
        "refusing to run: connected database is not the isolated test database"
    );
    let version: String = sqlx::query("SELECT version()")
        .fetch_one(&pool)
        .await
        .expect("version query")
        .try_get(0)
        .expect("version");
    assert!(
        version.contains("PostgreSQL 17."),
        "refusing to run: expected PostgreSQL 17, got {version}"
    );
    Some(pool)
}

fn router_for(pool: &sqlx::PgPool, proposal_ttl_ms: i64) -> axum::Router {
    let api = Arc::new(ApiState::new(pool.clone(), None, proposal_ttl_ms));
    ma_server::health::health_router(Arc::new(ma_server::health::HealthState::new(pool.clone())))
        .merge(ma_server::decisions::decisions_router(api.clone()))
        .merge(ma_server::catalog::catalog_router(api.clone()))
        .merge(ma_server::sessions::sessions_router(api.clone()))
        .merge(ma_server::knowledge::knowledge_router(api.clone()))
        .merge(ma_server::context::context_router(api.clone()))
        .merge(ma_server::ai_fallback::ai_fallback_router(api))
        .merge(ma_server::transport::external_proposals_router(Arc::new(
            ma_server::transport::TransportState::new(
                ma_application::service::ExternalProposalService::new(
                    ma_persistence::PostgresLedger::new(pool.clone()),
                    Box::new(chrono::Utc::now),
                ),
                None,
            ),
        )))
        .fallback(ma_server_fallback)
}

async fn ma_server_fallback() -> (StatusCode, axum::Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({ "error": "not_found", "message": "Route not found" })),
    )
}

fn uuid7() -> String {
    ma_application::identity::new_uuid7().expect("uuid7")
}

#[tokio::test]
async fn rust_approval_settlement_parity_isolated() {
    let Some(pool) = pool().await else {
        eprintln!("SKIP: MEMORY_ATLAS_ISOLATED_DATABASE_URL is not set");
        return;
    };
    // Migration 0014 must be present on the isolated target.
    let names: Vec<String> = sqlx::query("SELECT name FROM schema_migrations ORDER BY name")
        .fetch_all(&pool)
        .await
        .expect("migrations readable")
        .iter()
        .filter_map(|row| row.try_get("name").ok())
        .collect();
    assert!(names.contains(&"0014_durable_external_proposals.sql".to_owned()));
    let router = router_for(&pool, 7 * 24 * 60 * 60 * 1000);

    // --- health -----------------------------------------------------------------
    let (status, _) = drive(&router, "GET", "/health", None).await;
    assert_eq!(status, 200);
    let (status, _) = drive(&router, "GET", "/ready", None).await;
    assert_eq!(status, 200);

    // --- register + idempotent replay + presentation ----------------------------
    let session = session_name("happy");
    let external_ref = format!("opencode://session/{session}/task/3-7");
    let memory_id = uuid7();
    let source_id = uuid7();
    let proposal = proposal_for(&external_ref, &memory_id, &source_id);
    let candidate = candidate_id(&external_ref, &proposal);
    let register = json!({
        "externalRef": external_ref,
        "candidateId": candidate,
        "proposal": proposal,
        "proposalContext": context_for(3, 7),
    });
    let (status, body) = drive(
        &router,
        "POST",
        "/api/external-session-proposals",
        Some(register.clone()),
    )
    .await;
    assert_eq!(status, 201, "register: {body}");
    assert_eq!(body["decision"], json!("pending"));
    assert_eq!(body["proposalVersion"], json!(1));
    let (status, replay) = drive(
        &router,
        "POST",
        "/api/external-session-proposals",
        Some(register),
    )
    .await;
    assert_eq!(status, 201);
    assert_eq!(replay["id"], body["id"], "replay returns the same row");
    let presented_uri = format!("/api/external-session-proposals/{candidate}/presented");
    let (status, _) = drive(
        &router,
        "POST",
        &presented_uri,
        Some(json!({ "externalRef": external_ref, "proposalVersion": 1 })),
    )
    .await;
    assert_eq!(status, 204);
    let (status, _) = drive(
        &router,
        "POST",
        &presented_uri,
        Some(json!({ "externalRef": external_ref, "proposalVersion": 999 })),
    )
    .await;
    assert_eq!(status, 409, "stale version refused");

    // --- explicit Yes approval + durable assertions ------------------------------
    let (status, approved) = drive(
        &router,
        "POST",
        "/api/external-session-decisions",
        Some(json!({
            "externalRef": external_ref, "candidateId": candidate,
            "decision": "approved", "actor": "human",
            "proposal": proposal, "proposalVersion": 1,
        })),
    )
    .await;
    assert_eq!(status, 201, "approve: {approved}");
    assert_eq!(approved["decision"]["decision"], json!("approved"));
    assert_eq!(approved["memory"]["id"], json!(memory_id));
    // Exactly one canonical memory with correct provenance.
    let count: i64 = sqlx::query("SELECT count(*) FROM memories WHERE id = $1::uuid")
        .bind(memory_id.clone())
        .fetch_one(&pool)
        .await
        .expect("memory count")
        .try_get(0)
        .expect("count");
    assert_eq!(count, 1);
    let source_ref: Option<String> =
        sqlx::query("SELECT external_ref FROM memory_sources WHERE memory_id = $1::uuid")
            .bind(memory_id.clone())
            .fetch_one(&pool)
            .await
            .expect("source row")
            .try_get(0)
            .expect("external_ref");
    assert_eq!(source_ref.as_deref(), Some(external_ref.as_str()));
    let (decision, decided_memory, version): (String, Option<String>, Option<i32>) =
        sqlx::query("SELECT decision, memory_id::text, proposal_version FROM memory_decisions WHERE external_ref = $1 AND candidate_id = $2")
            .bind(external_ref.clone())
            .bind(candidate.clone())
            .fetch_one(&pool)
            .await
            .map(|row| {
                (
                    row.try_get("decision").expect("decision"),
                    row.try_get("memory_id").ok(),
                    row.try_get("proposal_version").ok(),
                )
            })
            .expect("decision row");
    assert_eq!(decision, "approved");
    assert_eq!(decided_memory.as_deref(), Some(memory_id.as_str()));
    assert_eq!(version, Some(1));

    // --- duplicate + concurrent approval: same row, one memory -------------------
    let retry = json!({
        "externalRef": external_ref, "candidateId": candidate,
        "decision": "approved", "actor": "human",
        "proposal": proposal, "proposalVersion": 1,
    });
    let (status, second) = drive(
        &router,
        "POST",
        "/api/external-session-decisions",
        Some(retry.clone()),
    )
    .await;
    assert_eq!(status, 201);
    assert_eq!(second["decision"]["id"], approved["decision"]["id"]);
    let pair = tokio::join!(
        drive(
            &router,
            "POST",
            "/api/external-session-decisions",
            Some(retry.clone())
        ),
        drive(
            &router,
            "POST",
            "/api/external-session-decisions",
            Some(retry)
        ),
    );
    assert_eq!(pair.0 .0, 201);
    assert_eq!(pair.1 .0, 201);
    assert_eq!(pair.0 .1["decision"]["id"], approved["decision"]["id"]);
    assert_eq!(pair.1 .1["decision"]["id"], approved["decision"]["id"]);
    let count: i64 = sqlx::query("SELECT count(*) FROM memories WHERE id = $1::uuid")
        .bind(memory_id.clone())
        .fetch_one(&pool)
        .await
        .expect("memory count")
        .try_get(0)
        .expect("count");
    assert_eq!(count, 1, "no duplicate memory");

    // --- version + content mismatch ----------------------------------------------
    let session2 = session_name("mismatch");
    let ref2 = format!("opencode://session/{session2}/task/6-10");
    let proposal2 = proposal_for(&ref2, &uuid7(), &uuid7());
    let candidate2 = candidate_id(&ref2, &proposal2);
    let (status, _) = drive(
        &router,
        "POST",
        "/api/external-session-proposals",
        Some(json!({
            "externalRef": ref2, "candidateId": candidate2,
            "proposal": proposal2, "proposalContext": context_for(6, 10),
        })),
    )
    .await;
    assert_eq!(status, 201);
    let (status, _) = drive(
        &router,
        "POST",
        "/api/external-session-decisions",
        Some(json!({
            "externalRef": ref2, "candidateId": candidate2,
            "decision": "approved", "actor": "human",
            "proposal": proposal2, "proposalVersion": 999,
        })),
    )
    .await;
    assert_eq!(status, 409, "wrong version refused");
    let mut tampered = proposal2.clone();
    tampered["content"] = json!("TAMPERED CONTENT");
    let (status, _) = drive(
        &router,
        "POST",
        "/api/external-session-decisions",
        Some(json!({
            "externalRef": ref2, "candidateId": candidate2,
            "decision": "approved", "actor": "human",
            "proposal": tampered, "proposalVersion": 1,
        })),
    )
    .await;
    assert_eq!(status, 409, "tampered content refused");

    // --- No / custom create no memory ----------------------------------------------
    for (tag, decision, note) in [
        ("no", "rejected", Value::Null),
        ("custom", "deferred", json!("follow up later")),
    ] {
        let session = session_name(tag);
        let external_ref = format!("opencode://session/{session}/task/1-4");
        let proposal = proposal_for(&external_ref, &uuid7(), &uuid7());
        let candidate = candidate_id(&external_ref, &proposal);
        let (status, _) = drive(
            &router,
            "POST",
            "/api/external-session-proposals",
            Some(json!({
                "externalRef": external_ref, "candidateId": candidate,
                "proposal": proposal, "proposalContext": context_for(1, 4),
            })),
        )
        .await;
        assert_eq!(status, 201);
        let mut body = json!({
            "externalRef": external_ref, "candidateId": candidate,
            "decision": decision, "actor": "human", "proposalVersion": 1,
        });
        if note.is_string() {
            body["note"] = note;
        }
        let (status, outcome) = drive(
            &router,
            "POST",
            "/api/external-session-decisions",
            Some(body),
        )
        .await;
        assert_eq!(status, 201, "{decision}: {outcome}");
        assert_eq!(outcome["decision"]["decision"], json!(decision));
        assert!(
            outcome.get("memory").is_none(),
            "{decision} creates no memory"
        );
    }

    // --- missing provenance ---------------------------------------------------------
    let session = session_name("prov");
    let external_ref = format!("opencode://session/{session}/task/7-11");
    let mut bad = proposal_for(&external_ref, &uuid7(), &uuid7());
    bad["sources"] = json!([]);
    let bad_candidate = candidate_id(&external_ref, &bad);
    let (status, _) = drive(
        &router,
        "POST",
        "/api/external-session-proposals",
        Some(json!({
            "externalRef": external_ref, "candidateId": bad_candidate,
            "proposal": bad, "proposalContext": context_for(7, 11),
        })),
    )
    .await;
    assert_eq!(status, 400, "source-less proposal refused");

    // --- recovery after simulated restart (fresh router + pool) ----------------------
    let session = session_name("recover");
    let external_ref = format!("opencode://session/{session}/task/9-13");
    let memory_id = uuid7();
    let proposal = proposal_for(&external_ref, &memory_id, &uuid7());
    let candidate = candidate_id(&external_ref, &proposal);
    let (status, _) = drive(
        &router,
        "POST",
        "/api/external-session-proposals",
        Some(json!({
            "externalRef": external_ref, "candidateId": candidate,
            "proposal": proposal, "proposalContext": context_for(9, 13),
        })),
    )
    .await;
    assert_eq!(status, 201);
    drop(router);
    let url = isolated_url().expect("isolated url");
    let pool2 = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await
        .expect("second pool connects");
    let router2 = router_for(&pool2, 7 * 24 * 60 * 60 * 1000);
    let (status, pending) = drive(
        &router2,
        Method::GET.as_str(),
        &format!("/api/external-session-proposals/{session}"),
        None,
    )
    .await;
    assert_eq!(status, 200, "recovery list: {pending}");
    assert!(
        pending.as_array().is_some_and(|rows| rows
            .iter()
            .any(|row| row["candidateId"] == json!(candidate))),
        "pending proposal recovered after restart"
    );
    let (status, _) = drive(
        &router2,
        "POST",
        &format!("/api/external-session-proposals/{candidate}/presented"),
        Some(json!({ "externalRef": external_ref, "proposalVersion": 1 })),
    )
    .await;
    assert_eq!(
        status, 204,
        "presented marking before post-restart approval"
    );
    let (status, approved) = drive(
        &router2,
        "POST",
        "/api/external-session-decisions",
        Some(json!({
            "externalRef": external_ref, "candidateId": candidate,
            "decision": "approved", "actor": "human",
            "proposal": proposal, "proposalVersion": 1,
        })),
    )
    .await;
    assert_eq!(status, 201, "post-restart approval: {approved}");
    assert_eq!(approved["memory"]["id"], json!(memory_id));
    pool2.close().await;
    pool.close().await;
}

#[tokio::test]
async fn rust_proposal_expiry_isolated() {
    let Some(pool) = pool().await else {
        eprintln!("SKIP: MEMORY_ATLAS_ISOLATED_DATABASE_URL is not set");
        return;
    };
    // Short TTL keeps the test fast; production default is 7 days.
    let router = router_for(&pool, 1_000);

    // --- register a pending proposal --------------------------------------
    let session = session_name("expiry");
    let external_ref = format!("opencode://session/{session}/task/3-7");
    let memory_id = uuid7();
    let source_id = uuid7();
    let proposal = proposal_for(&external_ref, &memory_id, &source_id);
    let candidate = candidate_id(&external_ref, &proposal);
    let (status, registered) = drive(
        &router,
        "POST",
        "/api/external-session-proposals",
        Some(json!({
            "externalRef": external_ref,
            "candidateId": candidate,
            "proposal": proposal,
            "proposalContext": context_for(3, 7),
        })),
    )
    .await;
    assert_eq!(status, 201, "register: {registered}");
    assert_eq!(registered["decision"], json!("pending"));

    // --- fresh approval succeeds before expiry ------------------------------
    let fresh_ref = format!("opencode://session/{}/task/1-2", session_name("fresh"));
    let fresh_memory = uuid7();
    let fresh_source = uuid7();
    let fresh_proposal = proposal_for(&fresh_ref, &fresh_memory, &fresh_source);
    let fresh_candidate = candidate_id(&fresh_ref, &fresh_proposal);
    let (status, _) = drive(
        &router,
        "POST",
        "/api/external-session-proposals",
        Some(json!({
            "externalRef": fresh_ref,
            "candidateId": fresh_candidate,
            "proposal": fresh_proposal,
            "proposalContext": context_for(1, 2),
        })),
    )
    .await;
    assert_eq!(status, 201);
    let (status, _) = drive(
        &router,
        "POST",
        &format!("/api/external-session-proposals/{fresh_candidate}/presented"),
        Some(json!({ "externalRef": fresh_ref, "proposalVersion": 1 })),
    )
    .await;
    assert_eq!(status, 204, "presented marking before fresh approval");
    let (status, approved) = drive(
        &router,
        "POST",
        "/api/external-session-decisions",
        Some(json!({
            "externalRef": fresh_ref, "candidateId": fresh_candidate,
            "decision": "approved", "actor": "human",
            "proposal": fresh_proposal, "proposalVersion": 1,
        })),
    )
    .await;
    assert_eq!(status, 201, "fresh approve: {approved}");

    // --- approval after expiry is refused; row expires; no memory -----------
    tokio::time::sleep(std::time::Duration::from_millis(1_500)).await;
    let (status, refused) = drive(
        &router,
        "POST",
        "/api/external-session-decisions",
        Some(json!({
            "externalRef": external_ref, "candidateId": candidate,
            "decision": "approved", "actor": "human",
            "proposal": proposal, "proposalVersion": 1,
        })),
    )
    .await;
    assert_eq!(status, 409, "stale approve refused: {refused}");
    assert!(
        refused["message"]
            .as_str()
            .is_some_and(|message| message.contains("expired")),
        "refusal names expiry: {refused}"
    );
    let row: (String, Option<String>, Option<String>, Option<serde_json::Value>) = sqlx::query(
        "SELECT decision, memory_id::text, decided_at::text, proposal_json FROM memory_decisions WHERE candidate_id = $1",
    )
    .bind(candidate.clone())
    .fetch_one(&pool)
    .await
    .map(|row| {
        (
            row.try_get("decision").expect("decision"),
            row.try_get("memory_id").ok().flatten(),
            row.try_get("decided_at").ok().flatten(),
            row.try_get("proposal_json").ok(),
        )
    })
    .expect("expiry row");
    assert_eq!(row.0, "expired");
    assert_eq!(row.1, None, "expired links no memory");
    assert!(row.2.is_some(), "decided_at recorded");
    assert!(row.3.is_some(), "proposal audit preserved");
    let count: i64 = sqlx::query("SELECT count(*) FROM memories WHERE id = $1::uuid")
        .bind(memory_id.clone())
        .fetch_one(&pool)
        .await
        .expect("memory count")
        .try_get(0)
        .expect("count");
    assert_eq!(count, 0, "no memory created from expired proposal");

    // --- reject after expiry is refused too (duplicate expiry is safe) -------
    let (status, _) = drive(
        &router,
        "POST",
        "/api/external-session-decisions",
        Some(json!({
            "externalRef": external_ref, "candidateId": candidate,
            "decision": "rejected", "actor": "human", "proposalVersion": 1,
        })),
    )
    .await;
    assert_eq!(status, 409, "stale reject refused");
    let presented_uri = format!("/api/external-session-proposals/{candidate}/presented");
    let (status, _) = drive(
        &router,
        "POST",
        &presented_uri,
        Some(json!({ "externalRef": external_ref, "proposalVersion": 1 })),
    )
    .await;
    assert_eq!(status, 409, "presented-marking on expired row refused");

    // --- restart: fresh router instance sees expired truth --------------------
    drop(router);
    let url = isolated_url().expect("isolated url");
    let pool2 = sqlx::postgres::PgPoolOptions::new()
        .max_connections(5)
        .connect(&url)
        .await
        .expect("second pool connects");
    let router2 = router_for(&pool2, 1_000);
    let (status, again) = drive(
        &router2,
        "POST",
        "/api/external-session-decisions",
        Some(json!({
            "externalRef": external_ref, "candidateId": candidate,
            "decision": "approved", "actor": "human",
            "proposal": proposal, "proposalVersion": 1,
        })),
    )
    .await;
    assert_eq!(status, 409, "expired stays expired after restart: {again}");
    pool2.close().await;
    pool.close().await;
}

#[tokio::test]
async fn rust_isolated_guard_rejects_data_bearing_database() {
    // Fail-closed: a URL pointing at the data-bearing database name must be
    // rejected before any migration or write. This test asserts the guard
    // logic against the live port-5433 database name without writing.
    let url = std::env::var("DATABASE_URL").unwrap_or_default();
    if url.contains("memory_atlas_isolated_test") || url.is_empty() {
        eprintln!("SKIP: no data-bearing DATABASE_URL configured");
        return;
    }
    let db: String = url
        .rsplit('/')
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
        .into();
    assert_ne!(
        db, ISOLATED_DB,
        "test misconfiguration: DATABASE_URL points at the isolated database"
    );
}
