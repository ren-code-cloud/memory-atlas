//! MA-DAILY-06 end-to-end relationship discovery tests.
//!
//! Verifies:
//! 1. Confirmed vs derived inferred relationship distinction & explainability
//! 2. Deduplication (confirmed explicit link suppresses duplicate inferred link)
//! 3. Stale-edge cleanup upon archive and rebuildability upon restore
//! 4. Strict project isolation (no cross-project inferred edges)
//! 5. Origin filter query params (`relationshipOrigin`, `includeInferred`)
//! 6. Zero automatic mutation of canonical Markdown (revision/hash unchanged)

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::{to_bytes, Body};
use axum::extract::ConnectInfo;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use ma_identity::{DeploymentRoot, PasswordAuthority};
use ma_server::auth::{initialize_local_deployment, AuthConfig, CookieMode};
use ma_server::standalone::{router, StandaloneState};
use serde_json::{json, Value};
use tower::ServiceExt;

const PASSWORD: &str = "synthetic relationships passphrase";
const EMAIL: &str = "relationships@example.test";
const FULL_NAME: &str = "Synthetic Relationships Operator";
const ORIGIN: &str = "http://127.0.0.1:9006";
const AUDIENCE: &str = "memory-atlas";

struct TestRoot {
    path: PathBuf,
}

impl TestRoot {
    fn create(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join("ma-daily-06-relationships");
        std::fs::create_dir_all(&base).expect("fixture base");
        for _ in 0..64 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let count = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!(
                "{label}-{}-{nanos:x}-{count:x}",
                std::process::id()
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Self { path: candidate },
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create fixture dir: {err}"),
            }
        }
        panic!("could not create unique fixture dir");
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn deployment_for(root: &TestRoot) -> DeploymentRoot {
    DeploymentRoot::for_test_with_audience(&root.path, AUDIENCE)
}

fn open_server(root: &TestRoot) -> (Arc<StandaloneState>, Router) {
    let deployment = deployment_for(root);
    let authority = Arc::new(PasswordAuthority::open(&deployment).expect("open authority"));
    let config = AuthConfig::new(
        CookieMode::LoopbackHttp,
        vec![ORIGIN.to_owned()],
        Vec::new(),
        64 * 1024,
        AUDIENCE,
    )
    .expect("auth config");
    let state = Arc::new(StandaloneState::new(deployment, authority, config).expect("standalone"));
    let app = router(&state);
    (state, app)
}

fn cookie_pair(cookies: &[String], name: &str) -> Option<String> {
    cookies.iter().find_map(|cookie| {
        let first = cookie.split(';').next()?;
        let (key, _) = first.split_once('=')?;
        (key == name).then(|| first.to_owned())
    })
}

fn cookie_value(cookies: &[String], name: &str) -> Option<String> {
    cookie_pair(cookies, name).and_then(|pair| pair.split_once('=').map(|(_, v)| v.to_owned()))
}

struct Session {
    cookie_header: String,
    csrf: String,
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    session: Option<&Session>,
    body: Option<Value>,
    extra_headers: &[(&str, &str)],
) -> (StatusCode, Vec<String>, Value) {
    let mut builder = Request::builder()
        .method(method.clone())
        .uri(uri)
        .header(header::ORIGIN, ORIGIN);
    if let Some(s) = session {
        builder = builder.header(header::COOKIE, &s.cookie_header);
        if method != Method::GET && method != Method::HEAD {
            builder = builder.header("x-csrf-token", &s.csrf);
        }
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let body_bytes = if let Some(val) = body {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
        Body::from(serde_json::to_vec(&val).unwrap())
    } else {
        Body::empty()
    };
    let mut req = builder.body(body_bytes).unwrap();
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 49152))));
    let res = app.clone().oneshot(req).await.expect("oneshot");
    let status = res.status();
    let cookies: Vec<String> = res
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok().map(str::to_owned))
        .collect();
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
    let val = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, cookies, val)
}

async fn setup() -> (TestRoot, Router, Session) {
    let root = TestRoot::create("rel");
    let deployment = deployment_for(&root);
    initialize_local_deployment(&deployment, FULL_NAME, EMAIL, PASSWORD, None)
        .expect("init deployment");
    let (_state, app) = open_server(&root);
    let (s, cookies, _) = send(
        &app,
        Method::POST,
        "/api/auth/login",
        None,
        Some(json!({ "email": EMAIL, "password": PASSWORD })),
        &[],
    )
    .await;
    assert_eq!(s, StatusCode::OK, "login failed");
    let session_cookie = cookie_pair(&cookies, "ma_local_session").expect("session cookie");
    let csrf_cookie = cookie_pair(&cookies, "ma_csrf").expect("csrf cookie");
    let csrf = cookie_value(&cookies, "ma_csrf").expect("csrf token");
    let session = Session {
        cookie_header: format!("{session_cookie}; {csrf_cookie}"),
        csrf,
    };
    let (sp, _, p) = send(
        &app,
        Method::POST,
        "/api/v1/repository/provision",
        Some(&session),
        Some(json!({})),
        &[],
    )
    .await;
    assert!(
        sp == StatusCode::OK || sp == StatusCode::CREATED,
        "provision failed ({sp}): {p}"
    );
    (root, app, session)
}

async fn create_memory(app: &Router, session: &Session, payload: Value, idem: &str) -> String {
    let (s1, _, p) = send(
        app,
        Method::POST,
        "/api/v1/memories",
        Some(session),
        Some(payload),
        &[],
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED, "prepare failed: {p}");
    let token = p["token"].as_str().unwrap().to_owned();

    let (s2, _, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/present"),
        Some(session),
        Some(json!({ "action": "approve" })),
        &[],
    )
    .await;
    assert_eq!(s2, StatusCode::OK);

    let (s3, _, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/decide"),
        Some(session),
        Some(json!({ "decision": "approve" })),
        &[("idempotency-key", idem)],
    )
    .await;
    assert_eq!(s3, StatusCode::OK);

    let (s4, _, pub_res) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/publish"),
        Some(session),
        None,
        &[],
    )
    .await;
    assert_eq!(s4, StatusCode::OK, "publish failed: {pub_res}");
    pub_res["memory"].as_str().unwrap().to_owned()
}

async fn archive_memory(
    app: &Router,
    session: &Session,
    memory_id: &str,
    integrity: &str,
    idem: &str,
) {
    let (s1, _, p) = send(
        app,
        Method::POST,
        &format!("/api/v1/memories/{memory_id}/archive"),
        Some(session),
        Some(json!({ "expectedIntegrity": integrity })),
        &[],
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED, "archive prepare failed: {p}");
    let token = p["token"].as_str().unwrap().to_owned();
    let (s2, _, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/present"),
        Some(session),
        Some(json!({ "action": "approve" })),
        &[],
    )
    .await;
    assert_eq!(s2, StatusCode::OK);
    let (s3, _, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/decide"),
        Some(session),
        Some(json!({ "decision": "approve" })),
        &[("idempotency-key", idem)],
    )
    .await;
    assert_eq!(s3, StatusCode::OK);
    let (s4, _, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/publish"),
        Some(session),
        None,
        &[],
    )
    .await;
    assert_eq!(s4, StatusCode::OK);
}

async fn restore_memory(
    app: &Router,
    session: &Session,
    memory_id: &str,
    integrity: &str,
    revision: i64,
    idem: &str,
) {
    let (s1, _, p) = send(
        app,
        Method::POST,
        &format!("/api/v1/memories/{memory_id}/restore"),
        Some(session),
        Some(json!({ "expectedIntegrity": integrity, "revision": revision })),
        &[],
    )
    .await;
    assert_eq!(s1, StatusCode::CREATED, "restore prepare failed: {p}");
    let token = p["token"].as_str().unwrap().to_owned();
    let (s2, _, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/present"),
        Some(session),
        Some(json!({ "action": "approve" })),
        &[],
    )
    .await;
    assert_eq!(s2, StatusCode::OK);
    let (s3, _, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/decide"),
        Some(session),
        Some(json!({ "decision": "approve" })),
        &[("idempotency-key", idem)],
    )
    .await;
    assert_eq!(s3, StatusCode::OK);
    let (s4, _, _) = send(
        app,
        Method::POST,
        &format!("/api/v1/proposals/{token}/publish"),
        Some(session),
        None,
        &[],
    )
    .await;
    assert_eq!(s4, StatusCode::OK);
}

#[tokio::test]
async fn ma_daily_06_derived_relationships_dedup_stale_isolation_and_markdown_immutability() {
    let (_root, app, session) = setup().await;

    // 1. Create M1 in proj-alpha.
    let m1 = create_memory(
        &app,
        &session,
        json!({
            "projectId": "proj-alpha",
            "draft": {
                "title": "SQLite WAL concurrency architecture",
                "summary": "Keep SQLite WAL busy timeouts bounded for safe indexing recovery.",
                "content": "Canonical WAL storage note for proj-alpha.",
                "knowledgeType": "decision",
                "importance": "high",
                "tags": ["sqlite", "indexing", "recovery"]
            }
        }),
        "idem-rel-1",
    )
    .await;

    // 2. Create M2 in proj-alpha WITH a confirmed explicit link to M1 and overlapping tags.
    let m2 = create_memory(
        &app,
        &session,
        json!({
            "projectId": "proj-alpha",
            "draft": {
                "title": "SQLite WAL recovery constraint",
                "summary": "Never block active reader sessions during background indexing recovery.",
                "content": "Explicitly linked constraint for WAL indexing recovery.",
                "knowledgeType": "constraint",
                "importance": "high",
                "tags": ["sqlite", "indexing", "recovery"],
                "relationships": [{
                    "targetMemoryId": m1,
                    "kind": "depends_on",
                    "note": "Explicit canonical governance link"
                }]
            }
        }),
        "idem-rel-2",
    )
    .await;

    // 3. Create M3 in proj-alpha with NO explicit link, sharing approved metadata + topic with M1/M2.
    let m3 = create_memory(
        &app,
        &session,
        json!({
            "projectId": "proj-alpha",
            "draft": {
                "title": "Bounded background indexing worker",
                "summary": "Background worker heals SQLite indexing recovery idempotently.",
                "content": "Derived relationship candidate in proj-alpha.",
                "knowledgeType": "solution",
                "importance": "medium",
                "tags": ["sqlite", "indexing", "recovery"]
            }
        }),
        "idem-rel-3",
    )
    .await;

    // 4. Create M4 in proj-beta with IDENTICAL tags and text -> MUST stay isolated!
    let m4 = create_memory(
        &app,
        &session,
        json!({
            "projectId": "proj-beta",
            "draft": {
                "title": "SQLite WAL concurrency architecture",
                "summary": "Keep SQLite WAL busy timeouts bounded for safe indexing recovery.",
                "content": "Isolated memory inside proj-beta.",
                "knowledgeType": "decision",
                "importance": "high",
                "tags": ["sqlite", "indexing", "recovery"]
            }
        }),
        "idem-rel-4",
    )
    .await;

    // Capture canonical M1 & M3 integrity BEFORE graph discovery.
    let (sr1, _, m1_before) = send(
        &app,
        Method::GET,
        &format!("/api/v1/memories/{m1}"),
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(sr1, StatusCode::OK);
    let m1_rev_before = m1_before["revision"].as_i64().unwrap();
    let m1_integrity_before = m1_before["integrity"].as_str().unwrap().to_owned();

    let (sr3, _, m3_before) = send(
        &app,
        Method::GET,
        &format!("/api/v1/memories/{m3}"),
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(sr3, StatusCode::OK);
    let m3_integrity = m3_before["integrity"].as_str().unwrap().to_owned();

    // 5. Query full graph (confirmed + derived inferred).
    let (sg, _, graph) = send(
        &app,
        Method::GET,
        "/api/v1/graph",
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(sg, StatusCode::OK, "graph failed: {graph}");
    let edges = graph["relationships"].as_array().unwrap();

    // Confirmed edge m2 -> m1 exists and is NOT duplicated by an inferred edge.
    let m1_m2: Vec<&Value> = edges
        .iter()
        .filter(|e| {
            let s = e["sourceMemoryId"].as_str().unwrap();
            let t = e["targetMemoryId"].as_str().unwrap();
            (s == m1 && t == m2) || (s == m2 && t == m1)
        })
        .collect();
    assert_eq!(
        m1_m2.len(),
        1,
        "confirmed link must not be duplicated by inferred edge: {m1_m2:?}"
    );
    assert_eq!(m1_m2[0]["origin"].as_str().unwrap(), "confirmed");
    assert_eq!(m1_m2[0]["kind"].as_str().unwrap(), "depends_on");

    // Inferred edges connect M3 to M1 and M2 inside proj-alpha with clear explanation & confidence.
    let inferred: Vec<&Value> = edges
        .iter()
        .filter(|e| e["origin"].as_str() == Some("inferred"))
        .collect();
    assert!(
        inferred.len() >= 2,
        "expected inferred edges connecting m3 in proj-alpha, got {inferred:?}"
    );
    for edge in &inferred {
        assert!(edge["confidence"].as_f64().unwrap() >= 0.45);
        assert!(!edge["explanation"].as_str().unwrap().is_empty());
        assert!(!edge["signals"].as_array().unwrap().is_empty());
    }

    // Strict project isolation: ZERO edges (confirmed or inferred) touch M4 (proj-beta).
    for edge in edges {
        assert_ne!(
            edge["sourceMemoryId"].as_str().unwrap(),
            m4,
            "cross-project leak: {edge}"
        );
        assert_ne!(
            edge["targetMemoryId"].as_str().unwrap(),
            m4,
            "cross-project leak: {edge}"
        );
    }

    // 6. Filter params: confirmed-only and inferred-only.
    let (sc, _, confirmed_only) = send(
        &app,
        Method::GET,
        "/api/v1/graph?relationshipOrigin=confirmed",
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(sc, StatusCode::OK);
    assert!(confirmed_only["relationships"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["origin"].as_str() == Some("confirmed")));

    let (si, _, inferred_only) = send(
        &app,
        Method::GET,
        "/api/v1/graph?relationshipOrigin=inferred",
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(si, StatusCode::OK);
    assert!(inferred_only["relationships"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e["origin"].as_str() == Some("inferred")));

    // 7. Archive M3 -> stale inferred edges touching M3 disappear immediately!
    archive_memory(&app, &session, &m3, &m3_integrity, "idem-rel-arch").await;
    let (sa, _, graph_after_arch) = send(
        &app,
        Method::GET,
        "/api/v1/graph",
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(sa, StatusCode::OK);
    for edge in graph_after_arch["relationships"].as_array().unwrap() {
        assert_ne!(
            edge["sourceMemoryId"].as_str().unwrap(),
            m3,
            "stale edge survived archive"
        );
        assert_ne!(
            edge["targetMemoryId"].as_str().unwrap(),
            m3,
            "stale edge survived archive"
        );
    }

    // 8. Restore M3 -> derived inferred relationships rebuild cleanly!
    let (sr3_arch, _, m3_arch) = send(
        &app,
        Method::GET,
        &format!("/api/v1/memories/{m3}/history/2"),
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(sr3_arch, StatusCode::OK);
    let m3_arch_integrity = m3_arch["integrity"].as_str().unwrap().to_owned();
    restore_memory(&app, &session, &m3, &m3_arch_integrity, 1, "idem-rel-rest").await;

    let (sr, _, graph_after_rest) = send(
        &app,
        Method::GET,
        "/api/v1/graph",
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(sr, StatusCode::OK);
    let rebuilt_inferred = graph_after_rest["relationships"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| {
            e["origin"].as_str() == Some("inferred")
                && (e["sourceMemoryId"].as_str() == Some(m3.as_str())
                    || e["targetMemoryId"].as_str() == Some(m3.as_str()))
        })
        .count();
    assert!(
        rebuilt_inferred >= 2,
        "derived relationships did not rebuild after restore"
    );

    // 9. Canonical Markdown never modified by relationship discovery:
    // M1 still has identical revision, integrity hash, and 0 explicit relationships!
    let (sm1, _, m1_after) = send(
        &app,
        Method::GET,
        &format!("/api/v1/memories/{m1}"),
        Some(&session),
        None,
        &[],
    )
    .await;
    assert_eq!(sm1, StatusCode::OK);
    assert_eq!(m1_after["revision"].as_i64().unwrap(), m1_rev_before);
    assert_eq!(m1_after["integrity"].as_str().unwrap(), m1_integrity_before);
    assert_eq!(m1_after["relationships"].as_array().unwrap().len(), 0);
}
