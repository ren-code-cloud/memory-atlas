//! Differential hybrid-search parity for POST /api/memories/search.
//!
//! Replays the shared battery contracts/fixtures/memory-search.battery.json
//! against the REAL search_router with InMemory adapters + the Rust
//! MockEmbeddingProvider — the Rust mirror of
//! server/scripts/verify-memory-search-parity.ts.
//!
//! Modes:
//!   MA_CAPTURE_MEMORY_SEARCH=<path>  record actuals, assert nothing.
//!   default                          assert row.rust and ts == rust per row
//!                                    (with meta.durationMs normalized on
//!                                    both sides).

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use ma_application::memory_read::MemoryRead;
use ma_application::retrieval::HybridSearchService;
use ma_persistence::memory_search::{
    InMemoryEmbeddingSearch, InMemoryLexicalSearch, MockEmbeddingProvider, SeededEmbedding,
};
use ma_persistence::InMemoryMemoryQueries;
use ma_server::search::{search_router, SearchState};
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
    #[allow(dead_code)]
    method: String,
    #[allow(dead_code)]
    path: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    authorization: Option<String>,
    #[allow(dead_code)]
    expect: Option<Value>,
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
    embeddings: Vec<SeededEmbeddingJson>,
}

#[derive(serde::Deserialize)]
struct ProjectSeed {
    id: String,
    #[serde(rename = "createdAt")]
    created_at: String,
}

#[derive(serde::Deserialize)]
struct SeededEmbeddingJson {
    #[serde(rename = "memoryId")]
    memory_id: String,
    provider: String,
    model: String,
    vector: Vec<f64>,
}

/// Deletes the nondeterministic meta.durationMs before comparison.
fn normalize(value: &Value) -> Value {
    let mut clone = value.clone();
    if let Some(meta) = clone
        .as_object_mut()
        .and_then(|object| object.get_mut("meta"))
        .and_then(|meta| meta.as_object_mut())
    {
        meta.remove("durationMs");
    }
    clone
}

fn router_for(seed: &Seed, token: bool) -> Router {
    let memories = seed.memories.clone();
    let embeddings = seed
        .embeddings
        .iter()
        .map(|record| SeededEmbedding {
            memory_id: record.memory_id.clone(),
            provider: record.provider.clone(),
            model: record.model.clone(),
            vector: record.vector.clone(),
        })
        .collect();
    let store = InMemoryMemoryQueries::new(
        seed.projects
            .iter()
            .map(|project| (project.id.clone(), project.created_at.clone()))
            .collect(),
        memories.clone(),
        vec![],
    );
    let lexical = InMemoryLexicalSearch::new(memories);
    let embedding_search = InMemoryEmbeddingSearch::new(seed.memories.clone(), embeddings);
    let service = HybridSearchService::new(
        store,
        lexical,
        embedding_search,
        MockEmbeddingProvider::new(),
        ma_application::retrieval::DEFAULT_MIN_SIMILARITY,
    );
    search_router(Arc::new(SearchState::new(
        service,
        token.then(|| TOKEN.to_owned()),
    )))
}

async fn drive(
    router: Router,
    method: Method,
    uri: &str,
    body: Option<String>,
    authorization: Option<&str>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(token) = authorization {
        builder = builder.header("authorization", token);
    }
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let request = builder
        .body(Body::from(body.unwrap_or_default()))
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

fn load_battery() -> Battery {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../contracts/fixtures/memory-search.battery.json"
    );
    let raw = std::fs::read_to_string(path).expect("battery fixture readable");
    serde_json::from_str(&raw).expect("battery fixture parses")
}

#[tokio::test]
async fn memory_search_battery_matches_both_columns() {
    let battery = load_battery();
    let capture_path = std::env::var("MA_CAPTURE_MEMORY_SEARCH").ok();

    let mut captures: std::collections::BTreeMap<String, Recorded> =
        std::collections::BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();

    for row in &battery.rows {
        let seed = &battery.seeds["primary"];
        let (status, body) = drive(
            router_for(seed, row.surface == "token"),
            Method::POST,
            &row.path,
            row.body.clone(),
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
        if actual.status != expected.status || normalize(&actual.body) != normalize(&expected.body)
        {
            failures.push(format!(
                "{}: actual {}/{} != recorded rust {}/{}",
                row.id, actual.status, actual.body, expected.status, expected.body
            ));
        }
        if let Some(ts) = &row.ts {
            if ts.status != expected.status || normalize(&ts.body) != normalize(&expected.body) {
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
        "memory-search battery failures:\n{}",
        failures.join("\n")
    );
    assert_eq!(battery.rows.len(), 46, "battery row inventory is stable");
}
