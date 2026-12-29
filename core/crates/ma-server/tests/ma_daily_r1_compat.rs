//! MA-DAILY-R1 (R1-06) fresh-provisioning, prior-version upgrade compatibility,
//! damaged FTS5 recovery, SQLite schema negative checks, and canonical Markdown
//! immutability integration tests.
//!
//! Every test runs in a completely isolated temporary deployment root using
//! `DeploymentRoot::for_test_with_audience` (zero process-env mutation).

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::body::{to_bytes, Body};
use axum::extract::ConnectInfo;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use ma_accounts::AccountsStore;
use ma_identity::{DeploymentRoot, PasswordAuthority};
use ma_server::auth::{initialize_local_deployment, AuthConfig, CookieMode};
use ma_server::standalone::{router, StandaloneState};
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tower::ServiceExt;

const PASSWORD: &str = "synthetic r1-06 compat passphrase";
const EMAIL: &str = "r1-compat@example.test";
const FULL_NAME: &str = "Synthetic R1 Compat Operator";
const ORIGIN: &str = "http://127.0.0.1:9016";
const AUDIENCE: &str = "memory-atlas-r1-compat";

struct TestRoot {
    path: PathBuf,
}

impl TestRoot {
    fn create(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join("ma-daily-r1-compat");
        std::fs::create_dir_all(&base).expect("create compat fixture base");
        for _ in 0..64 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!("{label}-{}-{nanos:x}-{seq:x}", std::process::id()));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Self { path: candidate },
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create unique compat dir: {err}"),
            }
        }
        panic!("could not create unique compat fixture dir after 64 attempts");
    }

    fn deployment(&self) -> DeploymentRoot {
        DeploymentRoot::for_test_with_audience(&self.path, AUDIENCE)
    }

    fn repository_db_path(&self) -> PathBuf {
        let repos_dir = self.path.join("repositories");
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&repos_dir)
            .expect("read repositories dir")
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| p.is_dir())
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "expected exactly one repository directory under {repos_dir:?}"
        );
        entries
            .pop()
            .unwrap()
            .join(".state")
            .join("repository.sqlite3")
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn auth_config() -> AuthConfig {
    AuthConfig::new(
        CookieMode::LoopbackHttp,
        vec![ORIGIN.to_owned()],
        Vec::new(),
        64 * 1024,
        AUDIENCE,
    )
    .expect("auth config")
}

fn open_server(root: &TestRoot, with_fts_worker: bool) -> (Arc<StandaloneState>, Router) {
    let deployment = root.deployment();
    let authority = Arc::new(PasswordAuthority::open(&deployment).expect("open authority"));
    let state =
        Arc::new(StandaloneState::new(deployment, authority, auth_config()).expect("standalone"));
    if with_fts_worker {
        state.start_fts_recovery_worker();
    }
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

struct HumanClient {
    app: Router,
    session: String,
    csrf: String,
}

impl HumanClient {
    async fn login(app: Router) -> Self {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/api/auth/login")
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({ "email": EMAIL, "password": PASSWORD }).to_string(),
            ))
            .expect("login req");
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4512))));
        let resp = app.clone().oneshot(req).await.expect("login resp");
        assert_eq!(resp.status(), StatusCode::OK);
        let cookies: Vec<String> = resp
            .headers()
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(str::to_owned))
            .collect();
        Self {
            app,
            session: cookie_pair(&cookies, "ma_local_session").expect("session cookie"),
            csrf: cookie_pair(&cookies, "ma_csrf").expect("csrf cookie"),
        }
    }

    fn csrf_value(&self) -> &str {
        self.csrf.split_once('=').map(|(_, v)| v).unwrap_or("")
    }

    async fn call(
        &self,
        method: Method,
        uri: &str,
        body: Option<Value>,
        idem_key: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method.clone())
            .uri(uri)
            .header(header::COOKIE, format!("{}; {}", self.session, self.csrf))
            .header(header::ORIGIN, ORIGIN);
        if method != Method::GET && method != Method::HEAD {
            builder = builder.header("x-csrf-token", self.csrf_value());
        }
        if let Some(key) = idem_key {
            builder = builder.header("idempotency-key", key);
        }
        let body = match body {
            Some(v) => {
                builder = builder.header(header::CONTENT_TYPE, "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let mut req = builder.body(body).expect("req");
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4512))));
        let resp = self.app.clone().oneshot(req).await.expect("resp");
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024)
            .await
            .expect("bytes");
        let val = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        };
        (status, val)
    }

    async fn provision(&self) {
        let (status, body) = self
            .call(Method::POST, "/api/v1/repository/provision", None, None)
            .await;
        assert!(
            status == StatusCode::OK || status == StatusCode::CREATED,
            "provision failed ({status}): {body}"
        );
    }

    async fn publish_memory(&self, payload: Value, idem_key: &str) -> String {
        let (s1, prepared) = self
            .call(Method::POST, "/api/v1/memories", Some(payload), None)
            .await;
        assert_eq!(s1, StatusCode::CREATED, "prepare failed: {prepared}");
        let token = prepared["token"].as_str().unwrap().to_owned();
        let (s2, _) = self
            .call(
                Method::POST,
                &format!("/api/v1/proposals/{token}/present"),
                Some(json!({ "action": "approve" })),
                None,
            )
            .await;
        assert_eq!(s2, StatusCode::OK);
        let (s3, _) = self
            .call(
                Method::POST,
                &format!("/api/v1/proposals/{token}/decide"),
                Some(json!({ "decision": "approve" })),
                Some(idem_key),
            )
            .await;
        assert_eq!(s3, StatusCode::OK);
        let (s4, saved) = self
            .call(
                Method::POST,
                &format!("/api/v1/proposals/{token}/publish"),
                None,
                None,
            )
            .await;
        assert_eq!(s4, StatusCode::OK, "publish failed: {saved}");
        saved["memory"].as_str().unwrap().to_owned()
    }

    async fn wait_for_fts_ready(&self, expected_docs: usize) -> Value {
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut last = Value::Null;
        while Instant::now() < deadline {
            let (status, body) = self.call(Method::GET, "/api/v1/index", None, None).await;
            if status == StatusCode::OK
                && body["installed"] == true
                && body["integrity"] == true
                && body["documents"] == expected_docs
                && body["indexed"] == expected_docs
                && body["stale"] == 0
                && body["readiness"] == "ready"
            {
                return body;
            }
            last = body;
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        panic!("timed out waiting for FTS5 readiness (expected_docs={expected_docs}), last={last}");
    }
}

async fn mcp_call(
    app: &Router,
    token: &str,
    tool: &str,
    arguments: Value,
) -> (StatusCode, bool, Value) {
    let payload = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": tool, "arguments": arguments }
    });
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .expect("mcp req");
    req.extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4513))));
    let resp = app.clone().oneshot(req).await.expect("mcp resp");
    let status = resp.status();
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024)
        .await
        .expect("mcp bytes");
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if status != StatusCode::OK || body.get("error").is_some() {
        return (status, true, body);
    }
    let result = &body["result"];
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let text = result["content"][0]["text"].as_str().unwrap_or("");
    let parsed = serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_owned()));
    (status, is_error, parsed)
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn snapshot_markdown_files(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, String)> {
    let mut snapshot = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
                let bytes = std::fs::read(&path).expect("read canonical markdown");
                let digest = sha256_hex(&bytes);
                snapshot.insert(path, (bytes, digest));
            }
        }
    }
    snapshot
}

/// R1-06 (1): Fresh provisioning auto-initializes the FTS5 overlay so new
/// repositories start search-ready with zero manual rebuild.
#[tokio::test]
async fn r1_06_fresh_provisioning_auto_initializes_fts5() {
    let root = TestRoot::create("fresh-fts5");
    initialize_local_deployment(&root.deployment(), FULL_NAME, EMAIL, PASSWORD, None)
        .expect("init deployment");

    let (state, app) = open_server(&root, false);
    let human = HumanClient::login(app).await;
    human.provision().await;

    let (status, index) = human.call(Method::GET, "/api/v1/index", None, None).await;
    assert_eq!(status, StatusCode::OK, "index status: {index}");
    assert_eq!(index["installed"], true);
    assert_eq!(index["integrity"], true);
    assert_eq!(index["documents"], 0);
    assert_eq!(index["indexed"], 0);
    assert_eq!(index["stale"], 0);
    assert_eq!(index["readiness"], "ready");

    let (search_status, search_body) = human
        .call(
            Method::POST,
            "/api/v1/memories/search",
            Some(json!({ "query": "emptyfreshcheck", "mode": "keyword" })),
            None,
        )
        .await;
    assert_eq!(search_status, StatusCode::OK, "search: {search_body}");
    assert_eq!(search_body["results"].as_array().unwrap().len(), 0);

    assert!(state.shutdown().await);
}

/// R1-06 (2): Upgrade from an isolated prior-version v2 foundation SQLite
/// fixture lacking FTS5 tables and lacking `projects` /
/// `project_workspace_mappings` overlays, with historical published Markdown
/// files bearing historical `project` frontmatter:
/// - opens cleanly without breaking SQLite schema compatibility classifier;
/// - background `fts_recovery` automatically initializes & populates FTS5;
/// - historical unregistered projects are discovered in `GET /api/v1/projects`;
/// - strict project isolation works out of the box, and enabling `sharedScope`
///   + `includeShared: true` includes shared-project memories only when
///   explicitly requested.
#[tokio::test]
async fn r1_06_prior_version_upgrade_auto_recovers_fts_discovers_projects_and_enforces_isolation() {
    let root = TestRoot::create("prior-upgrade");
    let owner_user_id =
        initialize_local_deployment(&root.deployment(), FULL_NAME, EMAIL, PASSWORD, None)
            .expect("init deployment");
    let agent_token = {
        let mut store = AccountsStore::open(&root.path).expect("accounts");
        store
            .issue_integration(
                &owner_user_id,
                "compat-agent",
                &["read".into(), "propose".into()],
            )
            .expect("issue integration")
            .1
    };

    // Stage historical published canonical Markdown + v2 foundation metadata.
    let (legacy_alpha_id, legacy_beta_id, shared_id) = {
        let (state, app) = open_server(&root, false);
        let human = HumanClient::login(app).await;
        human.provision().await;

        let alpha = human
            .publish_memory(
                json!({
                    "projectId": "legacy-alpha",
                    "draft": {
                        "title": "Legacy Alpha Architecture",
                        "summary": "Pre-upgrade decision in legacy-alpha",
                        "content": "Historical alpha memory carrying upgradeneedle token.",
                        "knowledgeType": "decision",
                        "importance": "high",
                        "tags": ["legacy", "alpha"]
                    }
                }),
                "idem-up-alpha",
            )
            .await;
        let beta = human
            .publish_memory(
                json!({
                    "projectId": "legacy-beta",
                    "draft": {
                        "title": "Legacy Beta Architecture",
                        "summary": "Pre-upgrade decision in legacy-beta",
                        "content": "Historical beta memory carrying upgradeneedle token.",
                        "knowledgeType": "decision",
                        "importance": "high",
                        "tags": ["legacy", "beta"]
                    }
                }),
                "idem-up-beta",
            )
            .await;
        let shared = human
            .publish_memory(
                json!({
                    "projectId": null,
                    "draft": {
                        "title": "Workspace Shared Standard",
                        "summary": "Workspace-wide convention",
                        "content": "Shared workspace memory carrying upgradeneedle token.",
                        "knowledgeType": "convention",
                        "importance": "medium",
                        "tags": ["shared"]
                    }
                }),
                "idem-up-shared",
            )
            .await;
        assert!(state.shutdown().await);
        (alpha, beta, shared)
    };

    // Convert the isolated fixture database into an exact pre-MA-INDEX-R1 /
    // pre-MA-DAILY-05 v2 foundation layout: NO FTS5 overlay tables and NO
    // `projects` / `project_workspace_mappings` overlay tables.
    let db_path = root.repository_db_path();
    {
        let conn = Connection::open(&db_path).expect("open fixture db");
        conn.execute_batch(
            "DROP TABLE IF EXISTS search_fts;
             DROP TABLE IF EXISTS search_documents;
             DROP TABLE IF EXISTS search_meta;
             DROP TABLE IF EXISTS projects;
             DROP TABLE IF EXISTS project_workspace_mappings;",
        )
        .expect("strip post-v2 overlays");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("user_version");
        assert_eq!(version, 2);
        let overlay_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master \
                 WHERE name IN ('search_fts','search_documents','search_meta','projects','project_workspace_mappings')",
                [],
                |row| row.get(0),
            )
            .expect("check overlays stripped");
        assert_eq!(overlay_count, 0);
    }

    // Verify canonical Markdown files exist on disk with historical project frontmatter.
    let md_files = snapshot_markdown_files(&root.path.join("repositories"));
    assert_eq!(md_files.len(), 3, "three canonical markdown files on disk");
    assert!(md_files.values().any(|(b, _)| {
        std::str::from_utf8(b)
            .unwrap()
            .contains("\"project_id\": \"legacy-alpha\"")
            || std::str::from_utf8(b)
                .unwrap()
                .contains("\"projectId\": \"legacy-alpha\"")
    }));

    // Boot upgraded server with background FTS5 recovery enabled.
    let (state, app) = open_server(&root, true);
    let human = HumanClient::login(app.clone()).await;

    // Opens cleanly through the strict SQLite schema compatibility classifier.
    let (list_status, list_body) = human
        .call(Method::GET, "/api/v1/memories", None, None)
        .await;
    assert_eq!(list_status, StatusCode::OK, "list memories: {list_body}");
    assert_eq!(list_body["items"].as_array().unwrap().len(), 3);

    // Background FTS5 recovery automatically initializes and populates all 3 docs
    // with zero manual /api/v1/index/rebuild call.
    let ready = human.wait_for_fts_ready(3).await;
    assert_eq!(ready["installed"], true);
    assert_eq!(ready["integrity"], true);
    assert_eq!(ready["documents"], 3);
    assert_eq!(ready["indexed"], 3);
    assert_eq!(ready["readiness"], "ready");

    // Historical unregistered projects are discovered in GET /api/v1/projects.
    let (proj_status, proj_list) = human
        .call(Method::GET, "/api/v1/projects", None, None)
        .await;
    assert_eq!(proj_status, StatusCode::OK, "projects: {proj_list}");
    let items = proj_list["items"].as_array().unwrap();
    let alpha_proj = items
        .iter()
        .find(|p| p["projectId"] == "legacy-alpha")
        .expect("legacy-alpha discovered");
    let beta_proj = items
        .iter()
        .find(|p| p["projectId"] == "legacy-beta")
        .expect("legacy-beta discovered");
    assert_eq!(alpha_proj["registered"], false);
    assert_eq!(alpha_proj["memoryCount"], 1);
    assert_eq!(beta_proj["registered"], false);
    assert_eq!(beta_proj["memoryCount"], 1);

    // Strict project isolation out of the box (default includeShared = false).
    let (_, err, strict_ctx) = mcp_call(
        &app,
        &agent_token,
        "memory_context",
        json!({
            "query": "upgradeneedle",
            "mode": "keyword",
            "projectId": "legacy-alpha",
            "budgetChars": 6000,
            "maxItems": 6
        }),
    )
    .await;
    assert!(!err, "strict ctx: {strict_ctx}");
    let strict_ids: Vec<&str> = strict_ctx["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["memoryId"].as_str().unwrap())
        .collect();
    assert_eq!(strict_ids, vec![legacy_alpha_id.as_str()]);

    // Register legacy-alpha with sharedScope: true and verify shared memories are
    // included ONLY when includeShared: true is explicitly requested.
    let (reg_status, registered) = human
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(json!({
                "projectId": "legacy-alpha",
                "displayName": "Legacy Alpha",
                "description": "Upgraded historical project",
                "sharedScope": true
            })),
            None,
        )
        .await;
    assert_eq!(reg_status, StatusCode::OK, "register: {registered}");
    assert_eq!(registered["registered"], true);
    assert_eq!(registered["sharedScope"], true);

    // Still strict when includeShared is false / omitted.
    let (_, err, still_strict) = mcp_call(
        &app,
        &agent_token,
        "memory_context",
        json!({
            "query": "upgradeneedle",
            "mode": "keyword",
            "projectId": "legacy-alpha",
            "includeShared": false,
            "budgetChars": 6000,
            "maxItems": 6
        }),
    )
    .await;
    assert!(!err, "still_strict: {still_strict}");
    let still_strict_ids: Vec<&str> = still_strict["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["memoryId"].as_str().unwrap())
        .collect();
    assert_eq!(still_strict_ids, vec![legacy_alpha_id.as_str()]);

    // With includeShared: true, returns legacy-alpha + shared, NEVER legacy-beta!
    let (_, err, with_shared) = mcp_call(
        &app,
        &agent_token,
        "memory_context",
        json!({
            "query": "upgradeneedle",
            "mode": "keyword",
            "projectId": "legacy-alpha",
            "includeShared": true,
            "budgetChars": 6000,
            "maxItems": 6
        }),
    )
    .await;
    assert!(!err, "with_shared: {with_shared}");
    let mut with_shared_ids: Vec<&str> = with_shared["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["memoryId"].as_str().unwrap())
        .collect();
    with_shared_ids.sort();
    let mut expected = vec![legacy_alpha_id.as_str(), shared_id.as_str()];
    expected.sort();
    assert_eq!(with_shared_ids, expected);
    assert!(!with_shared_ids.contains(&legacy_beta_id.as_str()));

    assert!(state.shutdown().await);
}

/// R1-06 (3): Damaged/corrupted FTS5 rows and FTS5 shadow tables recover
/// automatically via background `fts_recovery` without manual intervention,
/// restoring `integrity=true, documents==indexed, readiness="ready"` and
/// accurate keyword search hits.
#[tokio::test]
async fn r1_06_damaged_fts5_index_recovers_automatically_and_restores_search() {
    let root = TestRoot::create("damaged-fts5");
    initialize_local_deployment(&root.deployment(), FULL_NAME, EMAIL, PASSWORD, None)
        .expect("init deployment");

    let (m1, m2) = {
        let (state, app) = open_server(&root, false);
        let human = HumanClient::login(app).await;
        human.provision().await;
        let m1 = human
            .publish_memory(
                json!({
                    "projectId": "proj-fts",
                    "draft": {
                        "title": "Shadow Recovery One",
                        "summary": "First FTS recovery target",
                        "content": "Unique body token shadowhealtokenalpha for verification.",
                        "knowledgeType": "lesson",
                        "importance": "high"
                    }
                }),
                "idem-dmg-1",
            )
            .await;
        let m2 = human
            .publish_memory(
                json!({
                    "projectId": "proj-fts",
                    "draft": {
                        "title": "Shadow Recovery Two",
                        "summary": "Second FTS recovery target",
                        "content": "Unique body token shadowhealtokenbeta for verification.",
                        "knowledgeType": "lesson",
                        "importance": "medium"
                    }
                }),
                "idem-dmg-2",
            )
            .await;
        assert!(state.shutdown().await);
        (m1, m2)
    };

    let db_path = root.repository_db_path();

    // Cycle 1: Corrupt FTS5 content rows (wipe real rows and inject an orphan).
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute_batch(
            "DELETE FROM search_fts;
             INSERT INTO search_fts(title, tags, summary, knowledge_type, body, memory)
             VALUES('Bogus Orphan', 'corrupt', 'orphan', 'lesson', 'orphan body', '00000000-0000-7000-8000-999999999999');",
        )
        .expect("corrupt search_fts rows");
    }

    {
        let (state, app) = open_server(&root, true);
        let human = HumanClient::login(app).await;

        let ready = human.wait_for_fts_ready(2).await;
        assert_eq!(ready["integrity"], true);
        assert_eq!(ready["documents"], 2);
        assert_eq!(ready["indexed"], 2);
        assert_eq!(ready["readiness"], "ready");

        let (s1, hit1) = human
            .call(
                Method::POST,
                "/api/v1/memories/search",
                Some(json!({ "query": "shadowhealtokenalpha", "mode": "keyword" })),
                None,
            )
            .await;
        assert_eq!(s1, StatusCode::OK, "hit1: {hit1}");
        assert_eq!(hit1["results"].as_array().unwrap().len(), 1);
        assert_eq!(hit1["results"][0]["memory"]["id"], m1);

        assert!(state.shutdown().await);
    }

    // Cycle 2: Corrupt FTS5 shadow tables directly (`search_fts_idx` and
    // `search_fts_docsize`) so FTS5's internal inverted index and docsize map
    // are broken, then trigger search to wake background recovery.
    {
        let conn = Connection::open(&db_path).expect("open db");
        conn.execute_batch(
            "DELETE FROM search_fts_idx;
             DELETE FROM search_fts_docsize;",
        )
        .expect("corrupt fts5 shadow tables");
    }

    {
        let (state, app) = open_server(&root, true);
        let human = HumanClient::login(app).await;

        // Trigger search (which detects FTS unavailability / wakes recovery) and
        // wait for background fts_recovery to rebuild from canonical Markdown.
        let _ = human
            .call(
                Method::POST,
                "/api/v1/memories/search",
                Some(json!({ "query": "shadowhealtokenbeta", "mode": "keyword" })),
                None,
            )
            .await;

        let ready = human.wait_for_fts_ready(2).await;
        assert_eq!(ready["integrity"], true);
        assert_eq!(ready["documents"], 2);
        assert_eq!(ready["indexed"], 2);
        assert_eq!(ready["readiness"], "ready");

        let (s2, hit2) = human
            .call(
                Method::POST,
                "/api/v1/memories/search",
                Some(json!({ "query": "shadowhealtokenbeta", "mode": "keyword" })),
                None,
            )
            .await;
        assert_eq!(s2, StatusCode::OK, "hit2: {hit2}");
        assert_eq!(hit2["results"].as_array().unwrap().len(), 1);
        assert_eq!(hit2["results"][0]["memory"]["id"], m2);

        assert!(state.shutdown().await);
    }
}

/// R1-06 (4): SQLite compatibility negative checks — both an unsupported future
/// `user_version` and a tampered non-overlay schema MUST fail closed without
/// mutating a single byte of the fixture database.
#[tokio::test]
async fn r1_06_sqlite_compatibility_negative_checks_fail_closed_without_mutating_fixture() {
    // Subcase A: Unsupported future user_version (e.g. 99).
    {
        let root = TestRoot::create("neg-future-ver");
        initialize_local_deployment(&root.deployment(), FULL_NAME, EMAIL, PASSWORD, None)
            .expect("init deployment");
        {
            let (state, app) = open_server(&root, false);
            let human = HumanClient::login(app).await;
            human.provision().await;
            assert!(state.shutdown().await);
        }

        let db_path = root.repository_db_path();
        {
            let conn = Connection::open(&db_path).expect("open db");
            conn.execute_batch("PRAGMA user_version = 99;")
                .expect("set unsupported future user_version");
        }
        let bytes_before = std::fs::read(&db_path).expect("read db before");
        let hash_before = sha256_hex(&bytes_before);

        let (state, app) = open_server(&root, true);
        let human = HumanClient::login(app).await;
        let (s_repo, _) = human
            .call(Method::GET, "/api/v1/repository", None, None)
            .await;
        let (s_mem, _) = human
            .call(Method::GET, "/api/v1/memories", None, None)
            .await;
        let (s_idx, _) = human.call(Method::GET, "/api/v1/index", None, None).await;
        assert!(
            !s_repo.is_success(),
            "future user_version repository status must fail closed, got {s_repo}"
        );
        assert!(
            !s_mem.is_success(),
            "future user_version memories list must fail closed, got {s_mem}"
        );
        assert!(
            !s_idx.is_success(),
            "future user_version index status must fail closed, got {s_idx}"
        );
        assert!(state.shutdown().await);

        let bytes_after = std::fs::read(&db_path).expect("read db after");
        assert_eq!(
            sha256_hex(&bytes_after),
            hash_before,
            "unsupported future user_version database must never be mutated"
        );
        assert_eq!(bytes_after, bytes_before);
    }

    // Subcase B: Invalid/tampered non-overlay table at user_version = 2.
    {
        let root = TestRoot::create("neg-tampered-schema");
        initialize_local_deployment(&root.deployment(), FULL_NAME, EMAIL, PASSWORD, None)
            .expect("init deployment");
        {
            let (state, app) = open_server(&root, false);
            let human = HumanClient::login(app).await;
            human.provision().await;
            assert!(state.shutdown().await);
        }

        let db_path = root.repository_db_path();
        {
            let conn = Connection::open(&db_path).expect("open db");
            conn.execute_batch("CREATE TABLE rogue_non_overlay(id INTEGER PRIMARY KEY);")
                .expect("inject rogue non-overlay table");
        }
        let bytes_before = std::fs::read(&db_path).expect("read db before");
        let hash_before = sha256_hex(&bytes_before);

        let (state, app) = open_server(&root, true);
        let human = HumanClient::login(app).await;
        let (s_repo, _) = human
            .call(Method::GET, "/api/v1/repository", None, None)
            .await;
        let (s_mem, _) = human
            .call(Method::GET, "/api/v1/memories", None, None)
            .await;
        let (s_idx, _) = human.call(Method::GET, "/api/v1/index", None, None).await;
        assert!(
            !s_repo.is_success(),
            "tampered schema repository status must fail closed, got {s_repo}"
        );
        assert!(
            !s_mem.is_success(),
            "tampered schema memories list must fail closed, got {s_mem}"
        );
        assert!(
            !s_idx.is_success(),
            "tampered schema index status must fail closed, got {s_idx}"
        );
        assert!(state.shutdown().await);

        let bytes_after = std::fs::read(&db_path).expect("read db after");
        assert_eq!(
            sha256_hex(&bytes_after),
            hash_before,
            "tampered schema database must never be mutated"
        );
        assert_eq!(bytes_after, bytes_before);
    }
}

/// R1-06 (5): Provisioning, FTS5 recovery, project registration, workspace
/// binding, and derived graph rebuilding (`relationshipOrigin=all` producing
/// both confirmed and inferred edges) MUST NEVER mutate a single byte of any
/// canonical Markdown file on disk.
#[tokio::test]
async fn r1_06_derived_graph_fts_and_project_registration_never_mutate_canonical_markdown() {
    let root = TestRoot::create("md-immutability");
    initialize_local_deployment(&root.deployment(), FULL_NAME, EMAIL, PASSWORD, None)
        .expect("init deployment");

    let (m1, m2, m3) = {
        let (state, app) = open_server(&root, false);
        let human = HumanClient::login(app).await;
        human.provision().await;

        let m1 = human
            .publish_memory(
                json!({
                    "projectId": "proj-graph",
                    "draft": {
                        "title": "SQLite compatibility invariants",
                        "summary": "Keep canonical Markdown untouched during derived rebuilds.",
                        "content": "Canonical Markdown invariant body for graph immutability test.",
                        "knowledgeType": "decision",
                        "importance": "high",
                        "tags": ["sqlite", "markdown", "immutability"]
                    }
                }),
                "idem-imm-1",
            )
            .await;
        let m2 = human
            .publish_memory(
                json!({
                    "projectId": "proj-graph",
                    "draft": {
                        "title": "Derived overlay rebuild constraint",
                        "summary": "Derived overlays must rebuild cleanly without canonical edits.",
                        "content": "Explicitly linked constraint on SQLite derived overlays.",
                        "knowledgeType": "constraint",
                        "importance": "high",
                        "tags": ["sqlite", "markdown", "immutability"],
                        "relationships": [{
                            "targetMemoryId": m1,
                            "kind": "depends_on",
                            "note": "Confirmed canonical link"
                        }]
                    }
                }),
                "idem-imm-2",
            )
            .await;
        let m3 = human
            .publish_memory(
                json!({
                    "projectId": "proj-graph",
                    "draft": {
                        "title": "Background recovery worker verification",
                        "summary": "Derived graph and FTS recovery read canonical Markdown read-only.",
                        "content": "Candidate for derived inferred relationship in proj-graph.",
                        "knowledgeType": "solution",
                        "importance": "medium",
                        "tags": ["sqlite", "markdown", "immutability"]
                    }
                }),
                "idem-imm-3",
            )
            .await;
        assert!(state.shutdown().await);
        (m1, m2, m3)
    };

    // Snapshot EVERY canonical `.md` file byte-for-byte + SHA-256 BEFORE
    // stripping overlays, recovering FTS5, registering projects, and querying
    // the derived graph.
    let repos_dir = root.path.join("repositories");
    let before_snapshot = snapshot_markdown_files(&repos_dir);
    assert_eq!(before_snapshot.len(), 3, "three canonical markdown files");

    // Strip FTS5 overlay to force full background FTS5 recovery on restart.
    {
        let conn = Connection::open(root.repository_db_path()).expect("open db");
        conn.execute_batch(
            "DROP TABLE IF EXISTS search_fts;
             DROP TABLE IF EXISTS search_documents;
             DROP TABLE IF EXISTS search_meta;",
        )
        .expect("drop fts overlay");
    }

    let (state, app) = open_server(&root, true);
    let human = HumanClient::login(app).await;

    // Capture API revisions & integrity hashes before derived operations.
    let mut api_before = BTreeMap::new();
    for id in [&m1, &m2, &m3] {
        let (s, doc) = human
            .call(Method::GET, &format!("/api/v1/memories/{id}"), None, None)
            .await;
        assert_eq!(s, StatusCode::OK);
        api_before.insert(
            id.clone(),
            (
                doc["revision"].as_i64().unwrap(),
                doc["integrity"].as_str().unwrap().to_owned(),
            ),
        );
    }

    // 1. Background FTS5 recovery heals automatically.
    let ready = human.wait_for_fts_ready(3).await;
    assert_eq!(ready["readiness"], "ready");

    // 2. Register project and bind a workspace path.
    let (s_reg, reg_body) = human
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(json!({
                "projectId": "proj-graph",
                "displayName": "Graph Immutability Project",
                "description": "Tests derived graph rebuilds",
                "sharedScope": false
            })),
            None,
        )
        .await;
    assert_eq!(s_reg, StatusCode::OK, "register project: {reg_body}");
    let (s_bind, bind_body) = human
        .call(
            Method::POST,
            "/api/v1/projects/proj-graph/workspaces",
            Some(json!({ "workspacePath": "/work/proj-graph" })),
            None,
        )
        .await;
    assert_eq!(s_bind, StatusCode::OK, "bind workspace: {bind_body}");

    // 3. Query derived graph (`relationshipOrigin=all`): must return BOTH
    // confirmed and inferred edges!
    let (s_graph, graph) = human
        .call(
            Method::GET,
            "/api/v1/graph?relationshipOrigin=all",
            None,
            None,
        )
        .await;
    assert_eq!(s_graph, StatusCode::OK, "graph: {graph}");
    let edges = graph["relationships"].as_array().unwrap();
    let confirmed_count = edges
        .iter()
        .filter(|e| e["origin"].as_str() == Some("confirmed"))
        .count();
    let inferred_count = edges
        .iter()
        .filter(|e| e["origin"].as_str() == Some("inferred"))
        .count();
    assert!(
        confirmed_count >= 1,
        "expected confirmed edge in graph: {edges:?}"
    );
    assert!(
        inferred_count >= 1,
        "expected derived inferred edge in graph: {edges:?}"
    );

    // Verify API revisions & integrity hashes are 100% unchanged.
    for id in [&m1, &m2, &m3] {
        let (s, doc) = human
            .call(Method::GET, &format!("/api/v1/memories/{id}"), None, None)
            .await;
        assert_eq!(s, StatusCode::OK);
        let (rev_before, int_before) = &api_before[id];
        assert_eq!(doc["revision"].as_i64().unwrap(), *rev_before);
        assert_eq!(doc["integrity"].as_str().unwrap(), int_before.as_str());
    }

    assert!(state.shutdown().await);

    // Verify EVERY canonical `.md` file on disk is byte-for-byte identical with
    // identical SHA-256 hashes.
    let after_snapshot = snapshot_markdown_files(&repos_dir);
    assert_eq!(
        after_snapshot.len(),
        before_snapshot.len(),
        "no markdown files added or removed"
    );
    for (path, (bytes_before, hash_before)) in &before_snapshot {
        let (bytes_after, hash_after) = after_snapshot
            .get(path)
            .unwrap_or_else(|| panic!("canonical markdown file disappeared: {path:?}"));
        assert_eq!(
            hash_after, hash_before,
            "SHA-256 changed for canonical markdown file {path:?}"
        );
        assert_eq!(
            bytes_after, bytes_before,
            "raw bytes changed for canonical markdown file {path:?}"
        );
    }
}
