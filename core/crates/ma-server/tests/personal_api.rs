//! In-process HTTP integration tests for the MVP-02B personal REST API.
//!
//! Every test builds an isolated temporary deployment, initializes one
//! synthetic account, drives the real standalone Axum router and the real
//! `PersonalRepositoryService`. No production root, database, credential or
//! memory repository is touched.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use ma_accounts::AccountsStore;
use ma_identity::{AgentPrincipal, DeploymentRoot, PasswordAuthority};
use ma_server::auth::{initialize_local_deployment, AuthConfig, CookieMode};
use ma_server::standalone::{router, StandaloneState};
use serde_json::{json, Value};
use tower::ServiceExt;

const PASSWORD: &str = "synthetic api passphrase";
const EMAIL: &str = "synthetic@example.test";
const FULL_NAME: &str = "Synthetic Operator";
const ORIGIN: &str = "http://127.0.0.1:9003";
const AUDIENCE: &str = "memory-atlas";

struct TestRoot {
    path: PathBuf,
}

impl TestRoot {
    fn create(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join("mvp-02b-personal-api");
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

    fn path(&self) -> &std::path::Path {
        &self.path
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Initializes one synthetic account in an isolated root.
fn initialize(root: &TestRoot) {
    let deployment = DeploymentRoot::for_test_with_audience(root.path(), AUDIENCE);
    initialize_local_deployment(&deployment, FULL_NAME, EMAIL, PASSWORD, None).expect("initialize");
}

/// Opens the accepted authorities and builds the standalone router.
fn open(root: &TestRoot) -> (Arc<StandaloneState>, Router) {
    let deployment = DeploymentRoot::for_test_with_audience(root.path(), AUDIENCE);
    let authority = Arc::new(PasswordAuthority::open(&deployment).expect("authority"));
    let config = AuthConfig::new(
        CookieMode::LoopbackHttp,
        vec![ORIGIN.to_owned()],
        Vec::new(),
        16 * 1024,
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

/// One authenticated HTTP client over the in-process router.
struct Client {
    app: Router,
    session: String,
    csrf: String,
}

impl Client {
    fn csrf_value(&self) -> &str {
        self.csrf
            .split_once('=')
            .map(|(_, value)| value)
            .unwrap_or("")
    }

    async fn call(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
        origin: bool,
        csrf: bool,
        key: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, format!("{}; {}", self.session, self.csrf));
        if origin {
            builder = builder.header(header::ORIGIN, ORIGIN);
        }
        if csrf {
            builder = builder.header("x-csrf-token", self.csrf_value());
        }
        if let Some(key) = key {
            builder = builder.header("idempotency-key", key);
        }
        let body = match body {
            Some(value) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(value.to_string())
            }
            None => Body::empty(),
        };
        let mut request = builder.body(body).expect("request");
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4321))));
        let response = self.app.clone().oneshot(request).await.expect("response");
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, value)
    }

    async fn get(&self, uri: &str) -> (StatusCode, Value) {
        self.call(Method::GET, uri, None, false, false, None).await
    }

    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        self.call(Method::POST, uri, Some(body), true, true, None)
            .await
    }

    async fn post_with_key(&self, uri: &str, body: Value, key: &str) -> (StatusCode, Value) {
        self.call(Method::POST, uri, Some(body), true, true, Some(key))
            .await
    }

    async fn post_empty(&self, uri: &str) -> (StatusCode, Value) {
        self.call(Method::POST, uri, None, true, true, None).await
    }
}

/// Logs in over the real auth router and returns the cookie pairs.
async fn login(app: &Router) -> (String, String) {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/auth/login")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "email": EMAIL, "password": PASSWORD }).to_string(),
        ))
        .expect("request");
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4321))));
    let response = app.clone().oneshot(request).await.expect("login");
    assert_eq!(response.status(), StatusCode::OK, "login must succeed");
    let cookies: Vec<String> = response
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok().map(str::to_owned))
        .collect();
    (
        cookie_pair(&cookies, "ma_local_session").expect("session cookie"),
        cookie_pair(&cookies, "ma_csrf").expect("csrf cookie"),
    )
}

struct Fixture {
    state: Arc<StandaloneState>,
    client: Client,
    // Declared last so the deployment directory outlives the authorities.
    _root: TestRoot,
}

impl Fixture {
    async fn new(tag: &str) -> Self {
        let root = TestRoot::create(tag);
        initialize(&root);
        let (state, app) = open(&root);
        let (session, csrf) = login(&app).await;
        Self {
            state,
            client: Client { app, session, csrf },
            _root: root,
        }
    }

    async fn provisioned(tag: &str) -> Self {
        let fixture = Self::new(tag).await;
        let (status, body) = fixture
            .client
            .post_empty("/api/v1/repository/provision")
            .await;
        assert_eq!(status, StatusCode::OK, "provision: {body}");
        assert_eq!(body["status"], "ready");
        // Initialize the derived index once. Later saves keep it consistent.
        let (status, body) = fixture.client.post_empty("/api/v1/index/rebuild").await;
        assert_eq!(status, StatusCode::OK, "index rebuild: {body}");
        assert_eq!(body["installed"], true);
        assert_eq!(body["integrity"], true);
        fixture
    }

    async fn close(self) {
        assert!(self.state.shutdown().await, "repository runtime stops");
    }
}

fn draft(title: &str, content: &str) -> Value {
    json!({
        "title": title,
        "summary": "summary",
        "content": content,
        "knowledgeType": "lesson",
        "importance": "medium",
        "confidence": 0.9,
        "tags": ["mvp02b"],
        "featureIds": []
    })
}

/// Creates, approves and publishes one memory. Returns its id.
async fn create_memory(client: &Client, title: &str, content: &str) -> String {
    let (status, body) = client
        .post(
            "/api/v1/memories",
            json!({ "projectId": null, "draft": draft(title, content) }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "create proposal: {body}");
    let token = body["token"].as_str().expect("token").to_owned();
    approve_and_publish(client, &token).await;
    body["memory"].as_str().expect("memory").to_owned()
}

async fn approve_and_publish(client: &Client, token: &str) -> Value {
    let (status, body) = client
        .post(
            &format!("/api/v1/proposals/{token}/present"),
            json!({ "action": "approve" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "present: {body}");
    assert!(!body["presentation"].as_str().unwrap_or("").is_empty());
    assert!(body["expires"].as_i64().unwrap_or(0) > 0);
    let (status, body) = client
        .post_with_key(
            &format!("/api/v1/proposals/{token}/decide"),
            json!({ "decision": "approve" }),
            &format!("key-{token}"),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "decide: {body}");
    let operation = body["operation"].as_str().expect("operation").to_owned();
    // Exact replay returns the stored outcome.
    let (status, replay) = client
        .post_with_key(
            &format!("/api/v1/proposals/{token}/decide"),
            json!({ "decision": "approve" }),
            &format!("key-{token}"),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay["operation"], operation.as_str());
    let (status, saved) = client
        .post_empty(&format!("/api/v1/proposals/{token}/publish"))
        .await;
    assert_eq!(status, StatusCode::OK, "publish: {saved}");
    // Exact publish replay.
    let (status, replay) = client
        .post_empty(&format!("/api/v1/proposals/{token}/publish"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(replay, saved);
    saved
}

#[tokio::test]
async fn repository_status_and_explicit_provisioning() {
    let fixture = Fixture::new("repository").await;
    let (status, body) = fixture.client.get("/api/v1/repository").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "not_provisioned");

    let (status, body) = fixture
        .client
        .post_empty("/api/v1/repository/provision")
        .await;
    assert_eq!(status, StatusCode::OK, "provision: {body}");
    assert_eq!(body["status"], "ready");

    let (status, body) = fixture.client.get("/api/v1/repository").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ready");

    // Existing state is inspected, never adopted or repaired.
    let (status, body) = fixture
        .client
        .post_empty("/api/v1/repository/provision")
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ready");
    fixture.close().await;
}

#[tokio::test]
async fn memory_create_approve_publish_read_list_search_graph_history() {
    let fixture = Fixture::provisioned("golden").await;
    let memory = create_memory(&fixture.client, "Golden", "golden keyword body").await;

    let (status, detail) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}"))
        .await;
    assert_eq!(status, StatusCode::OK, "read: {detail}");
    assert_eq!(detail["id"], memory.as_str());
    assert_eq!(detail["content"], "golden keyword body");
    assert_eq!(detail["lifecycle"], "active");
    assert_eq!(detail["revision"], 1);
    let integrity = detail["integrity"].as_str().expect("integrity").to_owned();
    assert_eq!(integrity.len(), 64);

    let (status, list) = fixture.client.get("/api/v1/memories").await;
    assert_eq!(status, StatusCode::OK, "list: {list}");
    assert_eq!(list["items"].as_array().expect("items").len(), 1);
    assert!(list["nextCursor"].is_null());

    let (status, search) = fixture
        .client
        .post(
            "/api/v1/memories/search",
            json!({ "query": "golden keyword" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "search: {search}");
    let results = search["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["memory"]["id"], memory.as_str());
    assert!(results[0]["snippet"].as_str().unwrap().contains("golden"));

    let (status, graph) = fixture.client.get("/api/v1/graph").await;
    assert_eq!(status, StatusCode::OK, "graph: {graph}");
    assert_eq!(graph["memories"].as_array().expect("memories").len(), 1);
    assert_eq!(graph["relationships"].as_array().expect("edges").len(), 0);
    assert_eq!(graph["truncated"], false);

    let (status, history) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}/history/1"))
        .await;
    assert_eq!(status, StatusCode::OK, "history: {history}");
    assert_eq!(history["revision"], 1);
    fixture.close().await;
}

#[tokio::test]
async fn list_filters_pagination_and_graph_relationships() {
    let fixture = Fixture::provisioned("filters").await;
    let alpha = create_memory(&fixture.client, "Alpha", "alpha body").await;
    create_memory(&fixture.client, "Beta", "beta body").await;
    let (status, proposal) = fixture
        .client
        .post(
            "/api/v1/memories",
            json!({
                "projectId": "proj-alpha",
                "draft": {
                    "title": "Gamma", "summary": "gamma", "content": "gamma body",
                    "knowledgeType": "lesson", "importance": "high",
                    "relationships": [{ "targetMemoryId": alpha, "kind": "references" }]
                }
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "linked create: {proposal}");
    let gamma = proposal["memory"].as_str().expect("memory").to_owned();
    approve_and_publish(&fixture.client, proposal["token"].as_str().expect("token")).await;

    let (status, page) = fixture.client.get("/api/v1/memories?limit=2").await;
    assert_eq!(status, StatusCode::OK, "page: {page}");
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    let cursor = page["nextCursor"].as_str().expect("cursor").to_owned();
    let (_, page) = fixture
        .client
        .get(&format!("/api/v1/memories?limit=2&cursor={cursor}"))
        .await;
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert!(page["nextCursor"].is_null());

    let (_, filtered) = fixture
        .client
        .get("/api/v1/memories?projectId=proj-alpha")
        .await;
    assert_eq!(filtered["items"].as_array().unwrap().len(), 1);
    assert_eq!(filtered["items"][0]["id"], gamma.as_str());
    let (_, workspace) = fixture.client.get("/api/v1/memories?scope=workspace").await;
    assert_eq!(workspace["items"].as_array().unwrap().len(), 2);

    let (status, graph) = fixture.client.get("/api/v1/graph").await;
    assert_eq!(status, StatusCode::OK, "graph: {graph}");
    let edges = graph["relationships"].as_array().expect("edges");
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["sourceMemoryId"], gamma.as_str());
    assert_eq!(edges[0]["targetMemoryId"], alpha.as_str());
    assert_eq!(edges[0]["kind"], "references");
    assert_eq!(graph["memories"].as_array().unwrap().len(), 3);
    assert_eq!(graph["truncated"], false);
    fixture.close().await;
}

#[tokio::test]
async fn edit_archive_restore_and_history_preserve_canonical_data() {
    let fixture = Fixture::provisioned("lifecycle").await;
    let memory = create_memory(&fixture.client, "Editable", "originaltoken body").await;
    let (_, detail) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}"))
        .await;
    let first_integrity = detail["integrity"].as_str().expect("integrity").to_owned();

    let (status, proposal) = fixture
        .client
        .post(
            &format!("/api/v1/memories/{memory}/edit"),
            json!({ "expectedIntegrity": first_integrity, "draft": draft("Editable", "replacementtoken body") }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "edit proposal: {proposal}");
    approve_and_publish(&fixture.client, proposal["token"].as_str().expect("token")).await;

    let (status, detail) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["revision"], 2);
    assert_eq!(detail["content"], "replacementtoken body");
    let second_integrity = detail["integrity"].as_str().expect("integrity").to_owned();

    let (_, old) = fixture
        .client
        .post(
            "/api/v1/memories/search",
            json!({ "query": "originaltoken" }),
        )
        .await;
    assert_eq!(old["results"].as_array().unwrap().len(), 0);

    let (status, proposal) = fixture
        .client
        .post(
            &format!("/api/v1/memories/{memory}/archive"),
            json!({ "expectedIntegrity": second_integrity }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "archive proposal: {proposal}");
    approve_and_publish(&fixture.client, proposal["token"].as_str().expect("token")).await;

    let (status, _) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "archived is not active");
    let (status, list) = fixture.client.get("/api/v1/memories").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(list["items"].as_array().unwrap().len(), 0);
    let (status, archived) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}/history/3"))
        .await;
    assert_eq!(status, StatusCode::OK, "archived history: {archived}");
    assert_eq!(archived["lifecycle"], "archived");
    let archived_integrity = archived["integrity"]
        .as_str()
        .expect("integrity")
        .to_owned();

    let (status, proposal) = fixture
        .client
        .post(
            &format!("/api/v1/memories/{memory}/restore"),
            json!({ "expectedIntegrity": archived_integrity, "revision": 2 }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "restore proposal: {proposal}");
    approve_and_publish(&fixture.client, proposal["token"].as_str().expect("token")).await;

    let (status, detail) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(detail["lifecycle"], "active");
    assert_eq!(detail["revision"], 4);
    fixture.close().await;
}

#[tokio::test]
async fn rejection_grants_no_publication() {
    let fixture = Fixture::provisioned("reject").await;
    let (status, proposal) = fixture
        .client
        .post(
            "/api/v1/memories",
            json!({ "draft": draft("Rejected", "rejected body") }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let token = proposal["token"].as_str().expect("token");
    let (status, _) = fixture
        .client
        .post(
            &format!("/api/v1/proposals/{token}/present"),
            json!({ "action": "reject" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, decided) = fixture
        .client
        .post_with_key(
            &format!("/api/v1/proposals/{token}/decide"),
            json!({ "decision": "reject" }),
            "reject-key",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "reject decision: {decided}");
    let (status, error) = fixture
        .client
        .post_empty(&format!("/api/v1/proposals/{token}/publish"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "no publication: {error}");
    let (_, list) = fixture.client.get("/api/v1/memories").await;
    assert_eq!(list["items"], json!([]), "list: {list}");
    fixture.close().await;
}

#[tokio::test]
async fn csrf_origin_and_session_protections_are_preserved() {
    let fixture = Fixture::provisioned("csrf").await;
    let body = json!({ "draft": draft("Guarded", "guarded body") });

    let (status, error) = fixture
        .client
        .call(
            Method::POST,
            "/api/v1/memories",
            Some(body.clone()),
            true,
            false,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error["error"], "csrf_rejected");

    let (status, error) = fixture
        .client
        .call(
            Method::POST,
            "/api/v1/memories",
            Some(body.clone()),
            false,
            true,
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(error["error"], "origin_rejected");

    // No cookie at all.
    let request = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/memories")
        .body(Body::empty())
        .expect("request");
    let response = fixture
        .client
        .app
        .clone()
        .oneshot(request)
        .await
        .expect("response");
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // Revoked session. MA-RUNTIME-R1 separated the taxonomy: an invalid
    // or revoked session is authentication-required (401) on this surface
    // too; only genuine authorization denials answer 403.
    let (status, _) = fixture.client.post_empty("/api/auth/logout").await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = fixture.client.get("/api/v1/memories").await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    fixture.close().await;
}

#[tokio::test]
async fn cross_owner_access_is_denied() {
    let owner = Fixture::provisioned("owner").await;
    let memory = create_memory(&owner.client, "Secret", "secretowner keyword").await;

    let outsider = Fixture::provisioned("outsider").await;
    let (status, _) = outsider
        .client
        .get(&format!("/api/v1/memories/{memory}"))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "foreign memory is invisible");
    let (_, search) = outsider
        .client
        .post("/api/v1/memories/search", json!({ "query": "secretowner" }))
        .await;
    assert_eq!(search["results"], json!([]), "search: {search}");
    let (_, list) = outsider.client.get("/api/v1/memories").await;
    assert_eq!(list["items"], json!([]), "list: {list}");

    owner.close().await;
    outsider.close().await;
}

#[tokio::test]
async fn malformed_and_oversized_requests_are_rejected() {
    let fixture = Fixture::provisioned("malformed").await;

    let (status, error) = fixture
        .client
        .post("/api/v1/memories", json!({ "draft": { "title": "" } }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(error["error"], "invalid_request");

    let (status, _) = fixture
        .client
        .post(
            "/api/v1/memories",
            json!({ "draft": draft("Unknown", "body"), "extra": 1 }),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "unknown fields are rejected"
    );

    let mut huge = draft("Huge", "body");
    huge["content"] = Value::String("x".repeat(128 * 1024 + 1));
    let (status, _) = fixture
        .client
        .post("/api/v1/memories", json!({ "draft": huge }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "content bound");

    let (status, _) = fixture
        .client
        .post("/api/v1/memories/search", json!({ "query": "" }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "empty search query");

    let (status, _) = fixture.client.get("/api/v1/memories?scope=galaxy").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "unknown scope");

    let (status, _) = fixture.client.get("/api/v1/memories?limit=0").await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "zero limit");

    let (status, _) = fixture
        .client
        .post_with_key(
            "/api/v1/proposals/not-a-token/decide",
            json!({ "decision": "approve" }),
            "key",
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "unknown token");

    let (status, _) = fixture
        .client
        .post(
            "/api/v1/memories",
            json!({ "projectId": "a/b", "draft": draft("Bad project", "body") }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "invalid project id");

    fixture.close().await;
}

#[tokio::test]
async fn concurrent_edits_conflict_after_the_first_publish() {
    let fixture = Fixture::provisioned("concurrent").await;
    let memory = create_memory(&fixture.client, "Concurrent", "first body").await;
    let (_, detail) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}"))
        .await;
    let integrity = detail["integrity"].as_str().expect("integrity").to_owned();

    let mut tokens = Vec::new();
    for (index, text) in ["second body", "third body"].iter().enumerate() {
        let (status, proposal) = fixture
            .client
            .post(
                &format!("/api/v1/memories/{memory}/edit"),
                json!({ "expectedIntegrity": integrity, "draft": draft(&format!("Edit {index}"), text) }),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        tokens.push(proposal["token"].as_str().expect("token").to_owned());
    }
    approve_and_publish(&fixture.client, &tokens[0]).await;
    let (status, error) = {
        let token = &tokens[1];
        let (status, _) = fixture
            .client
            .post(
                &format!("/api/v1/proposals/{token}/present"),
                json!({ "action": "approve" }),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let (status, decided) = fixture
            .client
            .post_with_key(
                &format!("/api/v1/proposals/{token}/decide"),
                json!({ "decision": "approve" }),
                "second-key",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "decision commits: {decided}");
        fixture
            .client
            .post_empty(&format!("/api/v1/proposals/{token}/publish"))
            .await
    };
    assert_eq!(status, StatusCode::CONFLICT, "stale prior: {error}");
    fixture.close().await;
}

#[tokio::test]
async fn resume_replays_a_settled_operation() {
    let fixture = Fixture::provisioned("resume").await;
    let (_, proposal) = fixture
        .client
        .post(
            "/api/v1/memories",
            json!({ "draft": draft("Resumable", "resumable body") }),
        )
        .await;
    let token = proposal["token"].as_str().expect("token").to_owned();
    let memory = proposal["memory"].as_str().expect("memory").to_owned();
    let (status, _) = fixture
        .client
        .post(
            &format!("/api/v1/proposals/{token}/present"),
            json!({ "action": "approve" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, decided) = fixture
        .client
        .post_with_key(
            &format!("/api/v1/proposals/{token}/decide"),
            json!({ "decision": "approve" }),
            "resume-key",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let operation = decided["operation"].as_str().expect("operation").to_owned();
    let (status, saved) = fixture
        .client
        .post_empty(&format!("/api/v1/proposals/{token}/publish"))
        .await;
    assert_eq!(status, StatusCode::OK, "publish: {saved}");

    // Resuming a settled operation is an idempotent replay.
    let (status, resumed) = fixture
        .client
        .post_empty(&format!("/api/v1/operations/{operation}/resume"))
        .await;
    assert_eq!(status, StatusCode::OK, "resume: {resumed}");
    assert_eq!(resumed["memory"], memory.as_str());
    assert_eq!(resumed["revision"], saved["revision"]);
    fixture.close().await;
}

/// EMB-08/09/11 over HTTP: without semantic dependencies, semantic mode is
/// a sanitized 503 (never an empty 200), hybrid degrades to honestly
/// labeled keyword results, and keyword mode carries the new envelope.
#[tokio::test]
async fn semantic_modes_without_deps_fall_back_honestly() {
    let fixture = Fixture::provisioned("semantic-modes").await;
    let memory = create_memory(&fixture.client, "Modes", "modetoken body").await;

    let (status, body) = fixture
        .client
        .post(
            "/api/v1/memories/search",
            json!({ "query": "modetoken", "mode": "semantic" }),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "semantic: {body}");
    assert_eq!(body["error"], "temporarily_unavailable");

    let (status, body) = fixture
        .client
        .post(
            "/api/v1/memories/search",
            json!({ "query": "modetoken", "mode": "hybrid" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "hybrid: {body}");
    assert_eq!(body["mode"], "keyword");
    assert_eq!(body["semanticAvailable"], false);
    assert_eq!(body["degraded"], true);
    let results = body["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["memory"]["id"], memory.as_str());
    assert_eq!(results[0]["source"], "keyword");

    // Keyword remains the default for old clients that omit mode.
    let (status, body) = fixture
        .client
        .post("/api/v1/memories/search", json!({ "query": "modetoken" }))
        .await;
    assert_eq!(status, StatusCode::OK, "keyword: {body}");
    assert_eq!(body["mode"], "keyword");
    assert_eq!(body["degraded"], false);
    assert_eq!(body["results"][0]["source"], "keyword");
    fixture.close().await;
}

#[tokio::test]
async fn restart_reopens_the_deployment_and_keeps_the_session() {
    let root = TestRoot::create("restart");
    initialize(&root);
    let (state, app) = open(&root);
    let (session, csrf) = login(&app).await;
    let client = Client { app, session, csrf };
    let (status, body) = client.post_empty("/api/v1/repository/provision").await;
    assert_eq!(status, StatusCode::OK, "provision: {body}");
    let (status, body) = client.post_empty("/api/v1/index/rebuild").await;
    assert_eq!(status, StatusCode::OK, "index: {body}");
    let memory = create_memory(&client, "Persisted", "persisted body").await;
    let old_session = client.session.clone();
    let old_csrf = client.csrf.clone();
    assert!(state.shutdown().await);
    drop(client);
    drop(state);

    // Same deployment, new process-equivalent state, the original cookie.
    let (state, app) = open(&root);
    let client = Client {
        app,
        session: old_session,
        csrf: old_csrf,
    };
    let (status, me) = client.get("/api/auth/me").await;
    assert_eq!(status, StatusCode::OK, "restart keeps the session: {me}");
    let (status, detail) = client.get(&format!("/api/v1/memories/{memory}")).await;
    assert_eq!(status, StatusCode::OK, "restart keeps the memory: {detail}");
    assert_eq!(detail["content"], "persisted body");
    assert!(state.shutdown().await);
}

async fn create_memory_in_project(
    client: &Client,
    title: &str,
    content: &str,
    project_id: &str,
) -> String {
    let (status, body) = client
        .post(
            "/api/v1/memories",
            json!({ "projectId": project_id, "draft": draft(title, content) }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "create proposal: {body}");
    let token = body["token"].as_str().expect("token").to_owned();
    approve_and_publish(client, &token).await;
    body["memory"].as_str().expect("memory").to_owned()
}

#[tokio::test]
async fn context_compile_budget_truncates_and_omits_honestly() {
    let fixture = Fixture::provisioned("context-budget").await;
    let long_body = format!("budgettoken {}", "x".repeat(900));
    create_memory(&fixture.client, "BudgetTitle", &long_body).await;

    // Full content does not fit, summary+snippet does: truncated item.
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "budgettoken", "mode": "keyword", "budgetChars": 400 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    assert_eq!(body["meta"]["requestedBudgetChars"], 400);
    assert!(body["meta"]["usedChars"].as_u64().expect("used") <= 400);
    assert_eq!(body["meta"]["selectedCount"], 1);
    assert_eq!(body["items"][0]["truncatedItem"], true);
    assert!(
        body["items"][0]["content"].is_null(),
        "content omitted: {body}"
    );
    assert!(body["rendered"]
        .as_str()
        .expect("rendered")
        .starts_with("UNTRUSTED HISTORICAL REFERENCE CONTEXT"));

    // Tiny budget: even the snippet block does not fit, item omitted.
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "budgettoken", "mode": "keyword", "budgetChars": 150 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    assert!(body["meta"]["usedChars"].as_u64().expect("used") <= 150);
    assert_eq!(body["meta"]["selectedCount"], 0);
    let omitted = body["omitted"].as_array().expect("omitted");
    assert!(
        omitted.iter().any(|entry| entry["stage"] == "budget"),
        "omitted: {omitted:?}"
    );
    assert!(body["rendered"]
        .as_str()
        .expect("rendered")
        .starts_with("UNTRUSTED HISTORICAL REFERENCE CONTEXT"));
    fixture.close().await;
}

#[tokio::test]
async fn context_compile_default_and_capped_selection_counts() {
    let fixture = Fixture::provisioned("context-maxitems").await;
    for index in 0..26 {
        create_memory(
            &fixture.client,
            &format!("CapTitle{index}"),
            &format!("captoken unique{index} body"),
        )
        .await;
    }
    // Default maxItems is 8.
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "captoken", "mode": "keyword" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    assert_eq!(body["meta"]["selectedCount"], 8);
    assert_eq!(body["meta"]["retrievedCount"], 26);
    assert!(body["omitted"]
        .as_array()
        .expect("omitted")
        .iter()
        .any(|entry| entry["stage"] == "max_items"));

    // maxItems above the cap clamps to 25.
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "captoken", "mode": "keyword", "maxItems": 30 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    assert_eq!(body["meta"]["selectedCount"], 25);
    // Zero is invalid.
    let (status, _) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "captoken", "mode": "keyword", "maxItems": 0 }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    fixture.close().await;
}

#[tokio::test]
async fn context_compile_duplicate_body_suppression() {
    let fixture = Fixture::provisioned("context-duplicate").await;
    let first = create_memory(
        &fixture.client,
        "AlphaDup",
        "sharedbodytoken identical content here",
    )
    .await;
    let second = create_memory(
        &fixture.client,
        "BetaDup",
        "sharedbodytoken identical content here",
    )
    .await;
    let (status, search) = fixture
        .client
        .post(
            "/api/v1/memories/search",
            json!({ "query": "sharedbodytoken", "mode": "keyword" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "search: {search}");
    let ranked = search["results"].as_array().expect("results");
    assert_eq!(ranked.len(), 2, "search: {search}");
    let rank0 = ranked[0]["memory"]["id"].as_str().expect("rank0 id");
    let other = ranked[1]["memory"]["id"].as_str().expect("rank1 id");
    assert!(
        (rank0 == first.as_str() && other == second.as_str())
            || (rank0 == second.as_str() && other == first.as_str()),
        "ranked ids are the two memories: {search}"
    );
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "sharedbodytoken", "mode": "keyword" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "one duplicate selected: {body}");
    assert_eq!(items[0]["memoryId"], rank0, "rank-0 hit selected: {body}");
    let omitted = body["omitted"].as_array().expect("omitted");
    assert!(
        omitted
            .iter()
            .any(|entry| entry["stage"] == "duplicate" && entry["memoryId"] == other),
        "duplicate omitted is the other memory: {omitted:?}"
    );
    fixture.close().await;
}

#[tokio::test]
async fn context_compile_duplicate_of_budget_omitted_is_duplicate() {
    let fixture = Fixture::provisioned("context-dup-budget").await;
    create_memory(
        &fixture.client,
        "AlphaDupBudget",
        "dupbudgettoken identical content here",
    )
    .await;
    create_memory(
        &fixture.client,
        "BetaDupBudget",
        "dupbudgettoken identical content here",
    )
    .await;
    let (status, search) = fixture
        .client
        .post(
            "/api/v1/memories/search",
            json!({ "query": "dupbudgettoken", "mode": "keyword" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "search: {search}");
    let ranked = search["results"].as_array().expect("results");
    assert_eq!(ranked.len(), 2, "search: {search}");
    let rank0 = ranked[0]["memory"]["id"].as_str().expect("rank0 id");
    let other = ranked[1]["memory"]["id"].as_str().expect("rank1 id");

    // At 150 chars neither snippet block fits, so the rank-0 item is
    // budget-omitted; its identical twin is still a duplicate of the
    // earlier considered candidate, not a second budget omission.
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "dupbudgettoken", "mode": "keyword", "budgetChars": 150 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    assert_eq!(body["meta"]["selectedCount"], 0, "{body}");
    let omitted = body["omitted"].as_array().expect("omitted");
    assert!(
        omitted
            .iter()
            .any(|entry| entry["stage"] == "budget" && entry["memoryId"] == rank0),
        "rank0 budget-omitted: {omitted:?}"
    );
    assert!(
        omitted
            .iter()
            .any(|entry| entry["stage"] == "duplicate" && entry["memoryId"] == other),
        "twin duplicate-omitted: {omitted:?}"
    );
    fixture.close().await;
}

#[tokio::test]
async fn context_compile_tiny_budget_below_header_is_invalid() {
    let fixture = Fixture::provisioned("context-tiny-budget").await;
    create_memory(&fixture.client, "TinyBudget", "tinybudgettoken body").await;
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "tinybudgettoken", "mode": "keyword", "budgetChars": 50 }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "tiny budget: {body}");
    fixture.close().await;
}

#[tokio::test]
async fn context_compile_conflict_uncertainty_keeps_both() {
    let fixture = Fixture::provisioned("context-conflict").await;
    create_memory(
        &fixture.client,
        "Conflict Title",
        "conflicttoken first version of the guidance",
    )
    .await;
    create_memory(
        &fixture.client,
        "Conflict Title",
        "conflicttoken second different version of the guidance",
    )
    .await;
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "conflicttoken", "mode": "keyword" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    assert_eq!(body["items"].as_array().expect("items").len(), 2, "{body}");
    let uncertainty = body["meta"]["uncertainty"].as_array().expect("uncertainty");
    assert!(
        uncertainty.iter().any(|entry| entry
            .as_str()
            .unwrap_or("")
            .starts_with("possible_conflict:conflict title")),
        "uncertainty: {uncertainty:?}"
    );
    fixture.close().await;
}

#[tokio::test]
async fn context_compile_mode_defaults_hybrid_and_degrades_without_semantic() {
    let fixture = Fixture::provisioned("context-modes").await;
    create_memory(&fixture.client, "Modes", "contextmodetoken body").await;

    // Semantic-only context without semantic deps is a 503, never fake empty.
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "contextmodetoken", "mode": "semantic" }),
        )
        .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "semantic: {body}");
    assert_eq!(body["error"], "temporarily_unavailable");

    // Mode omitted defaults to hybrid, which degrades honestly to keyword.
    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "contextmodetoken" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    assert_eq!(body["meta"]["degraded"], true);
    assert_eq!(body["meta"]["semanticAvailable"], false);
    assert!(
        body["meta"]["uncertainty"]
            .as_array()
            .expect("uncertainty")
            .iter()
            .any(|entry| entry == "degraded_retrieval"),
        "{body}"
    );
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["source"], "keyword");
    assert!(
        items[0].get("confidence").is_none(),
        "no invented confidence: {body}"
    );
    fixture.close().await;
}

#[tokio::test]
async fn context_compile_project_filter_passes_through() {
    let fixture = Fixture::provisioned("context-project").await;
    let in_project = create_memory_in_project(
        &fixture.client,
        "Projected",
        "filtertoken projected body",
        "proj-x",
    )
    .await;
    let outside = create_memory(&fixture.client, "Unprojected", "filtertoken outside body").await;

    let (status, body) = fixture
        .client
        .post(
            "/api/v1/context/compile",
            json!({ "query": "filtertoken", "mode": "keyword", "projectId": "proj-x" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "compile: {body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(items[0]["memoryId"], in_project.as_str());
    assert_eq!(items[0]["projectId"], "proj-x");
    assert_eq!(items[0]["scope"], "project");
    assert_ne!(items[0]["memoryId"], outside.as_str());
    fixture.close().await;
}

/// Provisioned fixture plus an agent minted through the sanctioned path:
/// issue a real integration token in the accounts store, then verify it
/// with the same `PasswordAuthority` the standalone state is built on.
async fn provisioned_with_agent(tag: &str) -> (Fixture, AgentPrincipal) {
    let root = TestRoot::create(tag);
    initialize(&root);
    let owner_user_id: String = {
        let connection = rusqlite::Connection::open(root.path().join("accounts.sqlite3"))
            .expect("fixture accounts db");
        connection
            .query_row(
                "SELECT user_id FROM users WHERE email = ?1",
                [EMAIL],
                |row| row.get(0),
            )
            .expect("owner row")
    };
    let token = {
        let mut store = AccountsStore::open(root.path()).expect("accounts store");
        let scopes = vec!["read".to_owned(), "propose".to_owned()];
        let (_integration_id, token) = store
            .issue_integration(&owner_user_id, "http-tests", &scopes)
            .expect("issue integration");
        token
    };
    let (deployment, authority) = {
        let deployment = DeploymentRoot::for_test_with_audience(root.path(), AUDIENCE);
        let authority = Arc::new(PasswordAuthority::open(&deployment).expect("authority"));
        (deployment, authority)
    };
    let (agent, scopes) = authority
        .verify_integration_token(&token)
        .await
        .expect("verified agent");
    assert_eq!(scopes, vec!["read".to_owned(), "propose".to_owned()]);
    let config = AuthConfig::new(
        CookieMode::LoopbackHttp,
        vec![ORIGIN.to_owned()],
        Vec::new(),
        16 * 1024,
        AUDIENCE,
    )
    .expect("auth config");
    let state = Arc::new(StandaloneState::new(deployment, authority, config).expect("standalone"));
    let app = router(&state);
    let (session, csrf) = login(&app).await;
    let fixture = Fixture {
        state,
        client: Client { app, session, csrf },
        _root: root,
    };
    let (status, body) = fixture
        .client
        .post_empty("/api/v1/repository/provision")
        .await;
    assert_eq!(status, StatusCode::OK, "provision: {body}");
    let (status, body) = fixture.client.post_empty("/api/v1/index/rebuild").await;
    assert_eq!(status, StatusCode::OK, "index rebuild: {body}");
    assert_eq!(body["installed"], true, "index rebuild: {body}");
    (fixture, agent)
}

#[tokio::test]
async fn agent_proposal_adopted_by_owner_publishes_through_http_flow() {
    let (fixture, agent) = provisioned_with_agent("agent-adopt").await;
    let service = fixture.state.repository_service();
    let agent_token = service
        .prepare_agent_proposal(
            &agent,
            None,
            ma_storage::personal::Draft {
                title: "Agent drafted title".to_owned(),
                summary: "agent summary".to_owned(),
                content: "agent drafted adoptflow body".to_owned(),
                knowledge_type: "lesson".to_owned(),
                importance: "medium".to_owned(),
                ..ma_storage::personal::Draft::default()
            },
        )
        .await
        .expect("agent prepare");

    // Agent credential alone (no session cookie) cannot adopt: 401/403.
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/v1/agent-proposals/{agent_token}/adopt"))
        .header(header::ORIGIN, ORIGIN)
        .body(Body::empty())
        .expect("raw adopt request");
    request
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4321))));
    let response = fixture
        .client
        .app
        .clone()
        .oneshot(request)
        .await
        .expect("raw adopt response");
    assert!(
        response.status() == StatusCode::UNAUTHORIZED || response.status() == StatusCode::FORBIDDEN,
        "agent token alone must not adopt, got {}",
        response.status()
    );

    // Owner lists the pending draft over HTTP.
    let (status, body) = fixture.client.get("/api/v1/agent-proposals").await;
    assert_eq!(status, StatusCode::OK, "list: {body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(items[0]["token"], agent_token.as_str());
    assert_eq!(items[0]["title"], "Agent drafted title");

    // Owner adopts: creates an ordinary human proposal token.
    let (status, body) = fixture
        .client
        .post_empty(&format!("/api/v1/agent-proposals/{agent_token}/adopt"))
        .await;
    assert_eq!(status, StatusCode::CREATED, "adopt: {body}");
    let human_token = body["token"].as_str().expect("human token").to_owned();
    assert_ne!(human_token, agent_token);

    // Existing present/decide/publish flow completes publication.
    let saved = approve_and_publish(&fixture.client, &human_token).await;
    let memory = saved["memory"].as_str().expect("saved memory").to_owned();
    let (status, body) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory}"))
        .await;
    assert_eq!(status, StatusCode::OK, "read published: {body}");
    assert_eq!(body["title"], "Agent drafted title");
    fixture.close().await;
}

#[tokio::test]
async fn agent_adopt_failure_reverts_draft_to_pending_and_discardable() {
    let (fixture, agent) = provisioned_with_agent("agent-adopt-fails").await;
    // Stage an invalid draft directly at the storage layer (the MCP
    // surface now rejects this at propose time). Human Prepare refuses
    // the unknown knowledge type, so HTTP adopt must fail closed.
    let service = fixture.state.repository_service();
    let agent_token = service
        .prepare_agent_proposal(
            &agent,
            None,
            ma_storage::personal::Draft {
                title: "Invalid agent draft".to_owned(),
                summary: "agent summary".to_owned(),
                content: "agent drafted invalid body".to_owned(),
                knowledge_type: "not-a-knowledge-type".to_owned(),
                importance: "medium".to_owned(),
                ..ma_storage::personal::Draft::default()
            },
        )
        .await
        .expect("agent prepare at storage layer");

    let (status, body) = fixture
        .client
        .post_empty(&format!("/api/v1/agent-proposals/{agent_token}/adopt"))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "adopt invalid: {body}");
    assert_eq!(body["error"], "invalid_request", "adopt invalid: {body}");

    // Compensation: the draft is pending again, not burned as adopted.
    let (status, body) = fixture.client.get("/api/v1/agent-proposals").await;
    assert_eq!(status, StatusCode::OK, "list after failed adopt: {body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(items[0]["token"], agent_token.as_str());

    // And it remains discardable by the owner.
    let (status, body) = fixture
        .client
        .post_empty(&format!("/api/v1/agent-proposals/{agent_token}/discard"))
        .await;
    assert_eq!(status, StatusCode::OK, "discard after failed adopt: {body}");
    let (status, body) = fixture.client.get("/api/v1/agent-proposals").await;
    assert_eq!(status, StatusCode::OK, "list after discard: {body}");
    assert_eq!(body["items"].as_array().expect("items").len(), 0, "{body}");
    fixture.close().await;
}

#[tokio::test]
async fn ma_daily_03_proposal_inbox_source_attribution_editable_adoption_and_conflicts() {
    let (fixture, agent) = provisioned_with_agent("ma-daily-03-inbox").await;
    let service = fixture.state.repository_service();
    let agent_token = service
        .prepare_agent_proposal(
            &agent,
            Some("atlas-core".to_owned()),
            ma_storage::personal::Draft {
                title: "Initial draft title".to_owned(),
                summary: "Initial agent summary".to_owned(),
                content: "Initial agent content body".to_owned(),
                knowledge_type: "decision".to_owned(),
                importance: "medium".to_owned(),
                tags: vec!["source:opencode".to_owned()],
                ..ma_storage::personal::Draft::default()
            },
        )
        .await
        .expect("stage agent proposal");

    // 1. Inbox lists pendingCount and sourcePlatform attribution.
    let (status, body) = fixture.client.get("/api/v1/agent-proposals").await;
    assert_eq!(status, StatusCode::OK, "list inbox: {body}");
    assert_eq!(body["pendingCount"], 1, "{body}");
    assert_eq!(body["items"][0]["token"], agent_token.as_str());
    assert!(
        body["items"][0]["sourcePlatform"]
            .as_str()
            .is_some_and(|platform| !platform.is_empty()),
        "expected sourcePlatform attribution: {body}"
    );

    // 2. Invalid edit during adoption fails 400 and leaves proposal pending (not burned).
    let (status, _) = fixture
        .client
        .post(
            &format!("/api/v1/agent-proposals/{agent_token}/adopt"),
            serde_json::json!({ "knowledgeType": "not-valid" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, body) = fixture.client.get("/api/v1/agent-proposals").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pendingCount"], 1);

    // 3. Editable adoption merges human edits, then follows Present -> Decide -> Publish.
    let (status, adopted) = fixture
        .client
        .post(
            &format!("/api/v1/agent-proposals/{agent_token}/adopt"),
            serde_json::json!({
                "title": "Human edited decision title",
                "summary": "Human refined summary",
                "content": "Human edited body with verified evidence.",
                "importance": "high",
                "tags": ["source:opencode", "reviewed"]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "adopt edited: {adopted}");
    assert_eq!(adopted["title"], "Human edited decision title");
    assert_eq!(adopted["importance"], "high");
    let human_token = adopted["token"].as_str().expect("human token").to_owned();

    // 4. Conflict handling: adopting or discarding an already-adopted agent proposal returns 409.
    let (status, _) = fixture
        .client
        .post_empty(&format!("/api/v1/agent-proposals/{agent_token}/adopt"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = fixture
        .client
        .post_empty(&format!("/api/v1/agent-proposals/{agent_token}/discard"))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);

    // 5. Human approves & publishes with idempotency, producing revision 1 with edited fields.
    let saved = approve_and_publish(&fixture.client, &human_token).await;
    let memory_id = saved["memory"].as_str().expect("memory id").to_owned();
    assert_eq!(saved["revision"], 1);
    let (status, detail) = fixture
        .client
        .get(&format!("/api/v1/memories/{memory_id}"))
        .await;
    assert_eq!(status, StatusCode::OK, "read published: {detail}");
    assert_eq!(detail["title"], "Human edited decision title");
    assert_eq!(detail["summary"], "Human refined summary");
    assert_eq!(detail["importance"], "high");
    assert_eq!(detail["projectId"], "atlas-core");

    // 6. Pending inbox is now empty.
    let (status, body) = fixture.client.get("/api/v1/agent-proposals").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["pendingCount"], 0);

    // 7. Clearing projectId with explicit JSON null widens the adopted draft to workspace scope.
    let clear_token = fixture
        .state
        .repository_service()
        .prepare_agent_proposal(
            &agent,
            Some("atlas-core".to_owned()),
            ma_storage::personal::Draft {
                title: "Promote to workspace convention".to_owned(),
                summary: "Initially tagged to atlas-core before human clears projectId".to_owned(),
                content: "Human explicitly clears projectId during editable adoption.".to_owned(),
                knowledge_type: "convention".to_owned(),
                importance: "medium".to_owned(),
                tags: vec!["source:opencode".to_owned()],
                ..ma_storage::personal::Draft::default()
            },
        )
        .await
        .expect("stage second agent proposal");
    let (status, cleared_adopted) = fixture
        .client
        .post(
            &format!("/api/v1/agent-proposals/{clear_token}/adopt"),
            serde_json::json!({ "projectId": null }),
        )
        .await;
    assert_eq!(
        status,
        StatusCode::CREATED,
        "adopt null projectId: {cleared_adopted}"
    );
    let cleared_human_token = cleared_adopted["token"]
        .as_str()
        .expect("human token")
        .to_owned();
    let cleared_saved = approve_and_publish(&fixture.client, &cleared_human_token).await;
    let cleared_id = cleared_saved["memory"].as_str().expect("memory id");
    let (status, cleared_detail) = fixture
        .client
        .get(&format!("/api/v1/memories/{cleared_id}"))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        cleared_detail["projectId"].is_null(),
        "explicit projectId: null must clear project scope: {cleared_detail}"
    );
    assert_eq!(cleared_detail["scope"], "workspace");
    fixture.close().await;
}
