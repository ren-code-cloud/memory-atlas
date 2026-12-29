//! Integration tests for stable project identity, explicit workspace mapping,
//! project-scoped isolation, intentional shared scope, and historical
//! compatibility (MA-DAILY-05).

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
use ma_identity::{DeploymentRoot, PasswordAuthority};
use ma_server::auth::{initialize_local_deployment, AuthConfig, CookieMode};
use ma_server::standalone::{router, StandaloneState};
use serde_json::{json, Value};
use tower::ServiceExt;

const PASSWORD: &str = "synthetic projects passphrase";
const EMAIL: &str = "projects@example.test";
const FULL_NAME: &str = "Synthetic Projects Operator";
const ORIGIN: &str = "http://127.0.0.1:9005";
const AUDIENCE: &str = "memory-atlas";

struct TestRoot {
    path: PathBuf,
}

impl TestRoot {
    fn create(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join("ma-daily-05-projects");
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
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4321))));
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
        key: Option<&str>,
    ) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::COOKIE, format!("{}; {}", self.session, self.csrf))
            .header(header::ORIGIN, ORIGIN)
            .header("x-csrf-token", self.csrf_value());
        if let Some(k) = key {
            builder = builder.header("idempotency-key", k);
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
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4321))));
        let resp = self.app.clone().oneshot(req).await.expect("resp");
        let status = resp.status();
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("bytes");
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        (status, val)
    }

    async fn publish_memory(
        &self,
        project_id: Option<&str>,
        title: &str,
        content: &str,
        key: &str,
    ) -> String {
        let (s, prepared) = self
            .call(
                Method::POST,
                "/api/v1/memories",
                Some(json!({
                    "projectId": project_id,
                    "draft": {
                        "title": title,
                        "summary": format!("Summary for {title}"),
                        "content": content,
                        "knowledgeType": "decision",
                        "importance": "high"
                    }
                })),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::CREATED, "prepare: {prepared}");
        let token = prepared["token"].as_str().unwrap().to_owned();
        let (s, _) = self
            .call(
                Method::POST,
                &format!("/api/v1/proposals/{token}/present"),
                Some(json!({ "action": "approve" })),
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = self
            .call(
                Method::POST,
                &format!("/api/v1/proposals/{token}/decide"),
                Some(json!({ "decision": "approve" })),
                Some(key),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        let (s, saved) = self
            .call(
                Method::POST,
                &format!("/api/v1/proposals/{token}/publish"),
                None,
                None,
            )
            .await;
        assert_eq!(s, StatusCode::OK, "publish: {saved}");
        saved["memory"].as_str().unwrap().to_owned()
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
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4322))));
    let resp = app.clone().oneshot(req).await.expect("mcp resp");
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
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

#[tokio::test]
async fn ma_daily_05_project_identity_workspace_mappings_isolation_shared_scope_and_historical_compat(
) {
    let root = TestRoot::create("projects");
    let deployment = deployment_for(&root);
    let owner_user_id =
        initialize_local_deployment(&deployment, FULL_NAME, EMAIL, PASSWORD, None).expect("init");
    let agent_token = {
        let mut store = AccountsStore::open(&root.path).expect("accounts");
        let scopes = vec!["read".to_owned(), "propose".to_owned()];
        store
            .issue_integration(&owner_user_id, "opencode", &scopes)
            .expect("issue agent")
            .1
    };

    let (state, app) = open_server(&root);
    let human = HumanClient::login(app.clone()).await;

    let (s, _) = human
        .call(Method::POST, "/api/v1/repository/provision", None, None)
        .await;
    assert!(s == StatusCode::OK || s == StatusCode::CREATED);

    // 1. Historical compatibility: publish a memory for "legacy-proj" before any registration.
    let legacy_id = human
        .publish_memory(
            Some("legacy-proj"),
            "Legacy decision",
            "Historical memory referencing isolationneedle in legacy-proj.",
            "idem-legacy",
        )
        .await;

    let (s, list) = human
        .call(Method::GET, "/api/v1/projects", None, None)
        .await;
    assert_eq!(s, StatusCode::OK, "list projects: {list}");
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["projectId"], "legacy-proj");
    assert_eq!(items[0]["registered"], false);
    assert_eq!(items[0]["memoryCount"], 1);

    // 2. Register stable projects & bind explicit workspace paths with collision protection.
    let (s, alpha) = human
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(json!({
                "projectId": "proj-alpha",
                "displayName": "Project Alpha",
                "description": "Primary service",
                "sharedScope": false
            })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "create alpha: {alpha}");
    assert_eq!(alpha["registered"], true);

    let (s, beta) = human
        .call(
            Method::POST,
            "/api/v1/projects",
            Some(json!({
                "projectId": "proj-beta",
                "displayName": "Project Beta",
                "description": "Isolated sibling service",
                "sharedScope": true
            })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "create beta: {beta}");

    // Bind Windows-style path -> normalized cleanly to "c:/work/alpha".
    let (s, bound) = human
        .call(
            Method::POST,
            "/api/v1/projects/proj-alpha/workspaces",
            Some(json!({ "workspacePath": "C:\\Work\\Alpha\\" })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "bind alpha: {bound}");
    assert_eq!(bound["workspacePaths"], json!(["c:/Work/Alpha"]));

    // Exact path collision (different casing/separators on drive letter) -> 409 Conflict.
    let (s, _) = human
        .call(
            Method::POST,
            "/api/v1/projects/proj-beta/workspaces",
            Some(json!({ "workspacePath": "c:/Work/Alpha" })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "exact collision must fail 409");

    // Nested child collision -> 409 Conflict (prevents ambiguous nested workspaces).
    let (s, _) = human
        .call(
            Method::POST,
            "/api/v1/projects/proj-beta/workspaces",
            Some(json!({ "workspacePath": "c:/Work/Alpha/packages/api" })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "child overlap must fail 409");

    // Ancestor collision -> 409 Conflict.
    let (s, _) = human
        .call(
            Method::POST,
            "/api/v1/projects/proj-beta/workspaces",
            Some(json!({ "workspacePath": "c:/Work" })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "ancestor overlap must fail 409");

    // Unauthorized unbind from wrong project -> 404 Missing (cannot hijack another project's path).
    let (s, _) = human
        .call(
            Method::DELETE,
            "/api/v1/projects/proj-beta/workspaces",
            Some(json!({ "workspacePath": "c:/Work/Alpha" })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // Resolve workspace path (exact, child, unmapped, invalid traversal).
    let (s, res) = human
        .call(
            Method::POST,
            "/api/v1/projects/resolve-workspace",
            Some(json!({ "workspacePath": "C:\\Work\\Alpha\\src" })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK, "resolve child: {res}");
    assert_eq!(res["status"], "mapped");
    assert_eq!(res["projectId"], "proj-alpha");

    let (s, res_unmapped) = human
        .call(
            Method::POST,
            "/api/v1/projects/resolve-workspace",
            Some(json!({ "workspacePath": "/unrelated/path" })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(res_unmapped["status"], "unmapped");

    let (s, _) = human
        .call(
            Method::POST,
            "/api/v1/projects/resolve-workspace",
            Some(json!({ "workspacePath": "/work/../etc" })),
            None,
        )
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // Agent bearer token alone cannot access or mutate /api/v1/projects.
    let mut agent_req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/projects")
        .header(header::AUTHORIZATION, format!("Bearer {agent_token}"))
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "projectId": "hijack", "displayName": "Hijack" }).to_string(),
        ))
        .unwrap();
    agent_req
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4323))));
    let agent_resp = app.clone().oneshot(agent_req).await.unwrap();
    assert!(
        agent_resp.status() == StatusCode::UNAUTHORIZED
            || agent_resp.status() == StatusCode::FORBIDDEN
    );

    // 3. Publish memories in proj-alpha, proj-beta, and workspace-shared (projectId: null).
    let alpha_id = human
        .publish_memory(
            Some("proj-alpha"),
            "Alpha architecture note",
            "Exclusive alpha memory with isolationneedle token.",
            "idem-alpha",
        )
        .await;
    let beta_id = human
        .publish_memory(
            Some("proj-beta"),
            "Beta secret architecture note",
            "Exclusive beta memory with isolationneedle token.",
            "idem-beta",
        )
        .await;
    let shared_id = human
        .publish_memory(
            None,
            "Workspace shared coding convention",
            "Shared workspace convention with isolationneedle token.",
            "idem-shared",
        )
        .await;

    // 4. Strict project isolation via MCP memory_context & memory_search (default includeShared=false).
    let (_, err, strict_alpha_ctx) = mcp_call(
        &app,
        &agent_token,
        "memory_context",
        json!({
            "query": "isolationneedle",
            "mode": "hybrid",
            "projectId": "proj-alpha",
            "budgetChars": 6000,
            "maxItems": 6
        }),
    )
    .await;
    assert!(!err, "strict alpha ctx: {strict_alpha_ctx}");
    let strict_ids: Vec<&str> = strict_alpha_ctx["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["memoryId"].as_str().unwrap())
        .collect();
    assert_eq!(strict_ids, vec![alpha_id.as_str()]);

    // 5. Intentional shared scope via MCP memory_context (includeShared=true):
    // returns proj-alpha + shared workspace memory, NEVER proj-beta or legacy-proj!
    let (_, err, shared_alpha_ctx) = mcp_call(
        &app,
        &agent_token,
        "memory_context",
        json!({
            "query": "isolationneedle",
            "mode": "hybrid",
            "projectId": "proj-alpha",
            "includeShared": true,
            "budgetChars": 6000,
            "maxItems": 6
        }),
    )
    .await;
    assert!(!err, "shared alpha ctx: {shared_alpha_ctx}");
    let mut shared_ids: Vec<&str> = shared_alpha_ctx["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["memoryId"].as_str().unwrap())
        .collect();
    shared_ids.sort();
    let mut expected_shared = vec![alpha_id.as_str(), shared_id.as_str()];
    expected_shared.sort();
    assert_eq!(shared_ids, expected_shared);
    assert!(!shared_ids.contains(&beta_id.as_str()));
    assert!(!shared_ids.contains(&legacy_id.as_str()));

    // 6. Strict search on proj-beta via MCP memory_search returns ONLY beta_id.
    let (_, err, beta_search) = mcp_call(
        &app,
        &agent_token,
        "memory_search",
        json!({
            "query": "isolationneedle",
            "mode": "keyword",
            "projectId": "proj-beta"
        }),
    )
    .await;
    assert!(!err, "beta search: {beta_search}");
    let beta_ids: Vec<&str> = beta_search["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["memory"]["id"].as_str().unwrap())
        .collect();
    assert_eq!(beta_ids, vec![beta_id.as_str()]);

    state.repository_service().shutdown().await;
}
