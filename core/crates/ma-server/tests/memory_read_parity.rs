//! Differential read-parity test for the four read-only memory routes
//! (GET /api/memories, GET /api/memories/{memoryId},
//! GET /api/memories/{memoryId}/relationships, GET /api/graph).
//!
//! Replays the shared battery contracts/fixtures/memory-read.battery.json
//! against the REAL memory_read_router with InMemoryMemoryQueries seeded from
//! the battery's identical seed JSON — the Rust mirror of the TypeScript
//! runner server/scripts/verify-memory-read-parity.ts.
//!
//! Modes:
//!   MA_CAPTURE_MEMORY_READ=<path>  record actual {status, body} per row to
//!                                  that file and assert nothing (battery
//!                                  construction step).
//!   default                        assert every row's actual response equals
//!                                  row.rust, and additionally assert
//!                                  row.ts == row.rust (cross-language
//!                                  parity), so a stale TS column fails CI.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use ma_application::memory_read::{MemoryRead, RelationshipRead};
use ma_application::query::MemoryQueryService;
use ma_persistence::InMemoryMemoryQueries;
use ma_server::memory_read::{memory_read_router, MemoryReadState};
use serde_json::Value;
use tower::ServiceExt;

const TOKEN: &str = "atlas-parity-token";

#[derive(serde::Deserialize, serde::Serialize)]
struct Recorded {
    status: u16,
    body: Value,
}

#[derive(serde::Deserialize)]
struct Row {
    id: String,
    surface: String,
    #[serde(rename = "seedSet")]
    seed_set: String,
    method: String,
    path: String,
    #[serde(default)]
    authorization: Option<String>,
    #[allow(dead_code)]
    expect: Value,
    ts: Option<Recorded>,
    rust: Option<Recorded>,
}

#[derive(serde::Deserialize)]
struct Battery {
    seeds: std::collections::HashMap<String, Seed>,
    rows: Vec<Row>,
}

#[derive(serde::Deserialize)]
struct Seed {
    #[serde(default)]
    projects: Vec<ProjectSeed>,
    #[serde(default)]
    memories: Vec<MemoryRead>,
    #[serde(default)]
    relationships: Vec<RelationshipRead>,
}

#[derive(serde::Deserialize)]
struct ProjectSeed {
    id: String,
    #[serde(rename = "createdAt")]
    created_at: String,
}

fn store_for(seed: &Seed) -> InMemoryMemoryQueries {
    InMemoryMemoryQueries::new(
        seed.projects
            .iter()
            .map(|project| (project.id.clone(), project.created_at.clone()))
            .collect(),
        seed.memories.clone(),
        seed.relationships.clone(),
    )
}

fn router_for(seed: &Seed, token: bool) -> Router {
    let service = MemoryQueryService::new(store_for(seed));
    memory_read_router(Arc::new(MemoryReadState::new(
        service,
        token.then(|| TOKEN.to_owned()),
    )))
}

async fn drive(
    router: Router,
    method: Method,
    uri: &str,
    authorization: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = authorization {
        builder = builder.header("authorization", token);
    }
    let request = builder.body(Body::empty()).expect("valid request");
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

fn load_battery() -> Battery {
    // The crate root is core/crates/ma-server; the battery sits at the repo
    // root's contracts/fixtures directory.
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../contracts/fixtures/memory-read.battery.json"
    );
    let raw = std::fs::read_to_string(path).expect("battery fixture readable");
    serde_json::from_str(&raw).expect("battery fixture parses")
}

#[tokio::test]
async fn memory_read_battery_matches_both_columns() {
    let battery = load_battery();
    let capture_path = std::env::var("MA_CAPTURE_MEMORY_READ").ok();

    let mut captures: std::collections::BTreeMap<String, Recorded> =
        std::collections::BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();

    for row in &battery.rows {
        let seed = battery
            .seeds
            .get(&row.seed_set)
            .unwrap_or_else(|| panic!("seed set {} exists", row.seed_set));
        let method = Method::from_bytes(row.method.as_bytes()).expect("valid method");
        let (status, body) = drive(
            router_for(seed, row.surface == "token"),
            method,
            &row.path,
            row.authorization.as_deref(),
        )
        .await;
        let actual = Recorded {
            status: status.as_u16(),
            body,
        };
        if capture_path.is_some() {
            captures.insert(row.id.clone(), actual);
            continue;
        }
        let expected = row
            .rust
            .as_ref()
            .unwrap_or_else(|| panic!("row {} has a recorded rust column", row.id));
        if actual.status != expected.status || actual.body != expected.body {
            failures.push(format!(
                "{}: actual {}/{} != recorded rust {}/{}",
                row.id, actual.status, actual.body, expected.status, expected.body
            ));
        }
        if let Some(ts) = &row.ts {
            if ts.status != expected.status || ts.body != expected.body {
                failures.push(format!(
                    "{}: ts column {}/{} != rust column {}/{}",
                    row.id, ts.status, ts.body, expected.status, expected.body
                ));
            }
        }
    }

    if let Some(path) = &capture_path {
        std::fs::write(
            path,
            serde_json::to_string_pretty(&captures).expect("captures"),
        )
        .expect("write");
        println!("captured {} rows", captures.len());
        return;
    }

    assert!(
        failures.is_empty(),
        "memory-read battery failures:\n{}",
        failures.join("\n")
    );
    assert_eq!(battery.rows.len(), 32, "battery row inventory is stable");
}

#[tokio::test]
async fn security_headers_apply_to_read_routes() {
    let battery = load_battery();
    let seed = &battery.seeds["primary"];
    let router = router_for(seed, false);
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/memories")
        .body(Body::empty())
        .expect("valid request");
    let response = router.oneshot(request).await.expect("router responds");
    let headers = response.headers();
    assert_eq!(
        headers.get("x-content-type-options").expect("nosniff"),
        "nosniff"
    );
    assert_eq!(headers.get("x-frame-options").expect("DENY"), "DENY");
    assert_eq!(
        headers.get("referrer-policy").expect("no-referrer"),
        "no-referrer"
    );
    assert_eq!(headers.get("cache-control").expect("no-store"), "no-store");
}
