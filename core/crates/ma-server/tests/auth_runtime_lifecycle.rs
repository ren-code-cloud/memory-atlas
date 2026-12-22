//! Permanent actual-binary lifecycle tests for the authentication runtime.
//!
//! Each test spawns `CARGO_BIN_EXE_ma-auth` against an isolated temporary
//! deployment root with synthetic credentials. Children run with bounded
//! completion and are always reaped. No production root, database or
//! credential is touched. Helpers are reusable for later lifecycle tests.

use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PASSWORD: &str = "synthetic lifecycle passphrase";
const EMAIL: &str = "synthetic@example.test";
const FULL_NAME: &str = "Synthetic Operator";
const CHILD_DEADLINE: Duration = Duration::from_secs(60);
const HTTP_DEADLINE: Duration = Duration::from_secs(10);

/// Environment variables that must never leak into the isolated runtime.
const ISOLATED_ENVIRONMENT: &[&str] = &[
    "DATABASE_URL",
    "PGHOST",
    "PGUSER",
    "PGPASSWORD",
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "MEMORY_ATLAS_API_TOKEN",
    "API_TOKEN",
];

/// One uniquely owned temporary directory, removed on drop.
pub struct TestRoot {
    path: PathBuf,
}

impl TestRoot {
    pub fn create(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join("ma-imp-03c-2-lifecycle");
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

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// Captured outcome of one bounded child process.
pub struct ChildOutcome {
    status: std::process::ExitStatus,
    stdout: String,
    stderr: String,
}

impl ChildOutcome {
    pub fn succeeded(&self) -> bool {
        self.status.success()
    }

    pub fn combined(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

/// Concurrently drains both child pipes so a full pipe can never block the
/// child, and surfaces read failures instead of discarding them.
struct CapturedPipes {
    stdout: JoinHandle<std::io::Result<String>>,
    stderr: JoinHandle<std::io::Result<String>>,
}

impl CapturedPipes {
    fn start(child: &mut Child) -> Self {
        fn drain<R: Read + Send + 'static>(mut pipe: R) -> JoinHandle<std::io::Result<String>> {
            std::thread::spawn(move || {
                let mut bytes = Vec::new();
                pipe.read_to_end(&mut bytes)?;
                Ok(String::from_utf8_lossy(&bytes).into_owned())
            })
        }
        Self {
            stdout: drain(child.stdout.take().expect("child stdout is piped")),
            stderr: drain(child.stderr.take().expect("child stderr is piped")),
        }
    }

    /// Waits for both readers. Capture errors and panicked readers are failures.
    fn finish(self) -> std::io::Result<(String, String)> {
        let stdout = self
            .stdout
            .join()
            .map_err(|_| std::io::Error::other("stdout capture thread panicked"))??;
        let stderr = self
            .stderr
            .join()
            .map_err(|_| std::io::Error::other("stderr capture thread panicked"))??;
        Ok((stdout, stderr))
    }
}

fn isolated_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ma-auth"));
    for name in ISOLATED_ENVIRONMENT {
        command.env_remove(name);
    }
    command
}

/// Runs the actual binary with bounded completion and guaranteed reaping.
pub fn run_binary(arguments: &[&OsStr], stdin: Option<&str>) -> ChildOutcome {
    let mut command = isolated_command();
    command
        .args(arguments)
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn ma-auth");
    if let Some(input) = stdin {
        child
            .stdin
            .take()
            .expect("child stdin")
            .write_all(input.as_bytes())
            .expect("write child stdin");
    }
    let captured = CapturedPipes::start(&mut child);
    let deadline = Instant::now() + CHILD_DEADLINE;
    let status = loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("ma-auth exceeded the bounded deadline");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let (stdout, stderr) = captured.finish().expect("capture child output");
    ChildOutcome {
        status,
        stdout,
        stderr,
    }
}

/// Runs `ma-auth init` against one deployment root with stdin credentials.
pub fn init(root: &Path) -> ChildOutcome {
    run_binary(
        &[
            OsStr::new("init"),
            OsStr::new("--data-root"),
            root.as_os_str(),
            OsStr::new("--full-name"),
            OsStr::new(FULL_NAME),
            OsStr::new("--email"),
            OsStr::new(EMAIL),
        ],
        Some(&format!("{PASSWORD}\n")),
    )
}

/// Owned server child with concurrently drained output pipes. Killed and
/// reaped on drop, including on assertion failure.
pub struct ServerGuard {
    child: Child,
    captured: Option<CapturedPipes>,
}

impl ServerGuard {
    fn spawn(mut command: Command) -> Self {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command.spawn().expect("spawn ma-auth serve");
        let captured = CapturedPipes::start(&mut child);
        Self {
            child,
            captured: Some(captured),
        }
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(captured) = self.captured.take() {
            let _ = captured.finish();
        }
    }
}

/// Cookies extracted from `Set-Cookie` headers. Values are never printed.
#[derive(Default)]
struct CookieSet {
    session: Option<String>,
    csrf: Option<String>,
    session_raw: String,
    csrf_raw: String,
}

impl CookieSet {
    fn from_headers(headers: &reqwest::header::HeaderMap) -> Self {
        let mut set = Self::default();
        for value in headers.get_all(reqwest::header::SET_COOKIE) {
            let Ok(raw) = value.to_str() else { continue };
            let Some(pair) = raw.split(';').next() else {
                continue;
            };
            let Some((name, cookie_value)) = pair.split_once('=') else {
                continue;
            };
            if cookie_value.is_empty() {
                continue;
            }
            if name == "ma_local_session" || name == "__Host-ma_session" {
                set.session = Some(pair.to_owned());
                set.session_raw = raw.to_owned();
            } else if name == "ma_csrf" {
                set.csrf = Some(pair.to_owned());
                set.csrf_raw = raw.to_owned();
            }
        }
        set
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    fn session_value(&self) -> &str {
        self.session
            .as_deref()
            .and_then(|pair| pair.split_once('='))
            .map(|(_, value)| value)
            .expect("session cookie")
    }

    fn csrf_value(&self) -> &str {
        self.csrf
            .as_deref()
            .and_then(|pair| pair.split_once('='))
            .map(|(_, value)| value)
            .expect("csrf cookie")
    }
}

fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
    listener.local_addr().expect("address").port()
}

/// Spawns the actual runtime and waits for bounded readiness.
async fn start_server(root: &Path) -> (ServerGuard, String, reqwest::Client) {
    let port = free_loopback_port();
    let origin = format!("http://127.0.0.1:{port}");
    let bind = format!("127.0.0.1:{port}");
    let mut command = isolated_command();
    command
        .args([OsStr::new("serve"), OsStr::new("--data-root")])
        .arg(root)
        .arg(OsStr::new("--bind"))
        .arg(&bind)
        .arg(OsStr::new("--origin"))
        .arg(&origin)
        .stdin(Stdio::null());
    let guard = ServerGuard::spawn(command);
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_DEADLINE)
        .build()
        .expect("http client");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match client.get(format!("{origin}/api/auth/me")).send().await {
            Ok(response) if response.status().as_u16() == 401 => break,
            _ if Instant::now() >= deadline => {
                panic!("the authentication runtime did not become ready")
            }
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    (guard, origin, client)
}

#[test]
fn init_creates_the_accounts_database_and_repeat_is_rejected() {
    let root = TestRoot::create("init");
    let first = init(root.path());
    assert!(first.succeeded(), "first init failed");
    assert!(root.path().join("accounts.sqlite3").is_file());
    assert!(
        !first.combined().contains(PASSWORD),
        "the password must never be echoed"
    );

    let second = init(root.path());
    assert!(!second.succeeded(), "repeated init must be rejected");
    assert!(root.path().join("accounts.sqlite3").is_file());
}

#[test]
fn nonempty_root_is_rejected_without_mutation() {
    let root = TestRoot::create("nonempty");
    let marker = root.path().join("existing-repository");
    std::fs::write(&marker, b"keep").expect("marker");
    let outcome = init(root.path());
    assert!(!outcome.succeeded());
    assert_eq!(std::fs::read(&marker).expect("marker survives"), b"keep");
    assert!(!root.path().join("accounts.sqlite3").exists());
    assert!(!root.path().join(".state").exists());
}

#[test]
fn relative_deployment_root_is_rejected() {
    let outcome = run_binary(
        &[
            OsStr::new("init"),
            OsStr::new("--data-root"),
            OsStr::new("relative-root"),
            OsStr::new("--full-name"),
            OsStr::new(FULL_NAME),
            OsStr::new("--email"),
            OsStr::new(EMAIL),
        ],
        Some(&format!("{PASSWORD}\n")),
    );
    assert!(!outcome.succeeded());
}

#[tokio::test]
async fn http_session_lifecycle_over_the_actual_runtime() {
    let root = TestRoot::create("http-lifecycle");
    let initialized = init(root.path());
    assert!(initialized.succeeded(), "init failed");
    let (_server, origin, client) = start_server(root.path()).await;

    // Unauthenticated current-session request.
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .send()
        .await
        .expect("me");
    assert_eq!(response.status().as_u16(), 401);

    // Login.
    let response = client
        .post(format!("{origin}/api/auth/login"))
        .header("origin", &origin)
        .json(&serde_json::json!({ "email": EMAIL, "password": PASSWORD }))
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store, private")
    );
    let cookies = CookieSet::from_headers(response.headers());
    let session = cookies.session.clone().expect("session cookie");
    let csrf = cookies.csrf.clone().expect("csrf cookie");
    assert!(cookies.session_raw.contains("HttpOnly"));
    assert!(cookies.session_raw.contains("SameSite=Lax"));
    assert!(cookies.session_raw.contains("Path=/"));
    assert!(!cookies.session_raw.contains("Domain"));
    assert!(
        !cookies.session_raw.contains("Secure"),
        "loopback HTTP exception must not set Secure"
    );
    let body = response.text().await.expect("login body");
    assert!(!body.contains(PASSWORD));
    assert!(!body.contains(session.split_once('=').expect("pair").1));

    // Authenticated current session.
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .header("cookie", format!("{session}; {csrf}"))
        .send()
        .await
        .expect("me");
    assert_eq!(response.status().as_u16(), 200);
    let body = response.text().await.expect("me body");
    assert!(body.contains("human:"));
    assert!(body.contains("memory-atlas"));

    // Refresh with the current CSRF proof.
    let csrf_value = cookies.csrf_value().to_owned();
    let response = client
        .post(format!("{origin}/api/auth/refresh"))
        .header("origin", &origin)
        .header("cookie", format!("{session}; {csrf}"))
        .header("x-csrf-token", &csrf_value)
        .send()
        .await
        .expect("refresh");
    assert_eq!(response.status().as_u16(), 200);
    let rotated = CookieSet::from_headers(response.headers());
    let new_session = rotated.session.clone().expect("rotated session");
    let new_csrf = rotated.csrf.clone().expect("rotated csrf");
    assert!(new_session != session, "credentials must rotate");

    // The previous session is invalid; the refreshed one remains valid.
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .header("cookie", &session)
        .send()
        .await
        .expect("old me");
    assert_eq!(response.status().as_u16(), 401);
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .header("cookie", format!("{new_session}; {new_csrf}"))
        .send()
        .await
        .expect("new me");
    assert_eq!(response.status().as_u16(), 200);

    // Logout.
    let new_csrf_value = rotated
        .csrf
        .as_deref()
        .and_then(|pair| pair.split_once('='))
        .map(|(_, value)| value.to_owned())
        .expect("new csrf value");
    let response = client
        .post(format!("{origin}/api/auth/logout"))
        .header("origin", &origin)
        .header("cookie", format!("{new_session}; {new_csrf}"))
        .header("x-csrf-token", &new_csrf_value)
        .send()
        .await
        .expect("logout");
    assert_eq!(response.status().as_u16(), 204);
    let clearing = response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(clearing.contains("Max-Age=0"));

    // The logged-out session is invalid.
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .header("cookie", &new_session)
        .send()
        .await
        .expect("logged-out me");
    assert_eq!(response.status().as_u16(), 401);
}

impl ServerGuard {
    /// Sends a signal and waits for a bounded graceful exit.
    #[cfg(unix)]
    fn shutdown_with(&mut self, signal: &str) -> std::process::ExitStatus {
        let delivered = Command::new("kill")
            .arg(format!("-{signal}"))
            .arg(self.child.id().to_string())
            .status()
            .expect("send signal");
        assert!(delivered.success(), "signal delivery failed");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "server did not exit gracefully in time"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

async fn login_via(client: &reqwest::Client, origin: &str) -> CookieSet {
    let response = client
        .post(format!("{origin}/api/auth/login"))
        .header("origin", origin)
        .json(&serde_json::json!({ "email": EMAIL, "password": PASSWORD }))
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    CookieSet::from_headers(response.headers())
}

async fn refresh_via(client: &reqwest::Client, origin: &str, cookies: &CookieSet) -> CookieSet {
    let session = cookies.session.clone().expect("session");
    let csrf = cookies.csrf.clone().expect("csrf");
    let proof = csrf.split_once('=').expect("pair").1;
    let response = client
        .post(format!("{origin}/api/auth/refresh"))
        .header("origin", origin)
        .header("cookie", format!("{session}; {csrf}"))
        .header("x-csrf-token", proof)
        .send()
        .await
        .expect("refresh");
    assert_eq!(response.status().as_u16(), 200);
    CookieSet::from_headers(response.headers())
}

#[cfg(unix)]
#[tokio::test]
async fn sigterm_shutdown_and_restart_preserve_the_account() {
    let root = TestRoot::create("sigterm");
    assert!(init(root.path()).succeeded());
    let (mut server, origin, client) = start_server(root.path()).await;
    let cookies = login_via(&client, &origin).await;
    let status = server.shutdown_with("TERM");
    assert!(status.success(), "graceful SIGTERM exit must succeed");
    drop(server);

    let (_restarted, origin, client) = start_server(root.path()).await;
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .header("cookie", cookies.session.clone().expect("session"))
        .send()
        .await
        .expect("me after restart");
    assert_eq!(
        response.status().as_u16(),
        200,
        "the existing account still authenticates after restart"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn sigint_shutdown_is_graceful() {
    let root = TestRoot::create("sigint");
    assert!(init(root.path()).succeeded());
    let (mut server, _origin, _client) = start_server(root.path()).await;
    let status = server.shutdown_with("INT");
    assert!(status.success(), "graceful SIGINT exit must succeed");
}

#[tokio::test]
async fn competing_writer_is_rejected_while_the_runtime_holds_the_lock() {
    let root = TestRoot::create("competing-writer");
    assert!(init(root.path()).succeeded());
    let (_server, origin, client) = start_server(root.path()).await;

    let port = free_loopback_port();
    let second_origin = format!("http://127.0.0.1:{port}");
    let mut command = isolated_command();
    command
        .args([OsStr::new("serve"), OsStr::new("--data-root")])
        .arg(root.path())
        .arg(OsStr::new("--bind"))
        .arg(format!("127.0.0.1:{port}"))
        .arg(OsStr::new("--origin"))
        .arg(&second_origin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut second = command.spawn().expect("second writer");
    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = second.try_wait().expect("try_wait") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = second.kill();
            let _ = second.wait();
            panic!("the second writer neither failed nor exited");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success(), "a competing writer must be rejected");
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .send()
        .await
        .expect("me");
    assert_eq!(
        response.status().as_u16(),
        401,
        "the original runtime is still serving"
    );
}

#[tokio::test]
async fn csrf_proof_rotates_with_the_session() {
    let root = TestRoot::create("csrf-rotation");
    assert!(init(root.path()).succeeded());
    let (_server, origin, client) = start_server(root.path()).await;
    let cookies = login_via(&client, &origin).await;
    let refreshed = refresh_via(&client, &origin, &cookies).await;
    assert!(
        cookies.session != refreshed.session,
        "credentials must rotate"
    );
    assert!(cookies.csrf != refreshed.csrf, "credentials must rotate");
    assert!(!refreshed.csrf.as_deref().unwrap_or_default().is_empty());
    let old_session = cookies.session.expect("session");
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .header("cookie", old_session)
        .send()
        .await
        .expect("old me");
    assert_eq!(response.status().as_u16(), 401);
}

impl ServerGuard {
    /// Joins the concurrent readers after the child exited. Capture errors fail
    /// the test instead of being discarded.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn take_captured_output(&mut self) -> (String, String) {
        self.captured
            .take()
            .expect("output is captured exactly once")
            .finish()
            .expect("capture server output")
    }
}

/// Logs in against an explicit base URL and Origin.
async fn login_at(client: &reqwest::Client, base: &str, origin: &str) -> CookieSet {
    let response = client
        .post(format!("{base}/api/auth/login"))
        .header("origin", origin)
        .json(&serde_json::json!({ "email": EMAIL, "password": PASSWORD }))
        .send()
        .await
        .expect("login");
    assert_eq!(response.status().as_u16(), 200);
    CookieSet::from_headers(response.headers())
}

/// Refreshes against an explicit base URL and Origin.
async fn refresh_at(
    client: &reqwest::Client,
    base: &str,
    origin: &str,
    cookies: &CookieSet,
) -> CookieSet {
    let session = cookies.session.clone().expect("session");
    let csrf = cookies.csrf.clone().expect("csrf");
    let proof = csrf.split_once('=').expect("pair").1;
    let response = client
        .post(format!("{base}/api/auth/refresh"))
        .header("origin", origin)
        .header("cookie", format!("{session}; {csrf}"))
        .header("x-csrf-token", proof)
        .send()
        .await
        .expect("refresh");
    assert_eq!(response.status().as_u16(), 200);
    CookieSet::from_headers(response.headers())
}

/// Starts the actual runtime in secure cookie mode.
async fn start_secure_server(root: &Path) -> (ServerGuard, String, reqwest::Client) {
    let port = free_loopback_port();
    let origin = "https://memory-atlas.example";
    let bind = format!("127.0.0.1:{port}");
    let mut command = isolated_command();
    command
        .args([OsStr::new("serve"), OsStr::new("--data-root")])
        .arg(root)
        .arg(OsStr::new("--bind"))
        .arg(&bind)
        .arg(OsStr::new("--origin"))
        .arg(origin)
        .arg(OsStr::new("--secure"))
        .stdin(Stdio::null());
    let guard = ServerGuard::spawn(command);
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(HTTP_DEADLINE)
        .build()
        .expect("http client");
    let base = format!("http://127.0.0.1:{port}");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match client.get(format!("{base}/api/auth/me")).send().await {
            Ok(response) if response.status().as_u16() == 401 => break,
            _ if Instant::now() >= deadline => panic!("secure runtime did not become ready"),
            _ => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    (guard, base, client)
}

fn cookie_cleared(raw_headers: &[String], name: &str) -> bool {
    raw_headers
        .iter()
        .any(|raw| raw.starts_with(&format!("{name}=;")) && raw.contains("Max-Age=0"))
}

#[tokio::test]
async fn secure_mode_cookie_lifecycle_with_individual_clearing() {
    let root = TestRoot::create("secure-cookie");
    assert!(init(root.path()).succeeded());
    let (server, base, client) = start_secure_server(root.path()).await;
    let origin = "https://memory-atlas.example";

    let cookies = login_at(&client, &base, origin).await;
    assert!(cookies.session_raw.starts_with("__Host-ma_session="));
    assert!(cookies.session_raw.contains("Secure"));
    assert!(cookies.session_raw.contains("HttpOnly"));
    assert!(cookies.session_raw.contains("SameSite=Lax"));
    assert!(cookies.session_raw.contains("Path=/"));
    assert!(!cookies.session_raw.contains("Domain"));

    let rotated = refresh_at(&client, &base, origin, &cookies).await;
    assert!(rotated.session_raw.starts_with("__Host-ma_session="));
    assert!(rotated.session_raw.contains("Secure"));
    assert!(rotated.session != cookies.session, "the session rotates");
    assert!(rotated.csrf != cookies.csrf, "the csrf proof rotates");

    let new_session = rotated.session.clone().expect("rotated session");
    let new_csrf = rotated.csrf.clone().expect("rotated csrf");
    let new_proof = new_csrf.split_once('=').expect("pair").1;
    let response = client
        .post(format!("{base}/api/auth/logout"))
        .header("origin", origin)
        .header("cookie", format!("{new_session}; {new_csrf}"))
        .header("x-csrf-token", new_proof)
        .send()
        .await
        .expect("logout");
    assert_eq!(response.status().as_u16(), 204);
    assert_eq!(
        response
            .headers()
            .get("cache-control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store, private")
    );
    let clearing: Vec<String> = response
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok().map(str::to_owned))
        .collect();
    assert!(
        cookie_cleared(&clearing, "__Host-ma_session"),
        "session cookie clears individually"
    );
    assert!(
        cookie_cleared(&clearing, "ma_csrf"),
        "csrf cookie clears individually"
    );

    // Graceful signal shutdown is Unix-only, so the shutdown and diagnostic
    // verification are guarded like the other lifecycle tests.
    #[cfg(unix)]
    {
        let mut server = server;
        let status = server.shutdown_with("TERM");
        assert!(status.success(), "graceful SIGTERM exit must succeed");
        let (stdout, stderr) = server.take_captured_output();
        let diagnostics = format!("{stdout}\n{stderr}");
        let secrets = [
            ("password", PASSWORD),
            ("original session", cookies.session_value()),
            ("rotated session", rotated.session_value()),
            ("original csrf", cookies.csrf_value()),
            ("rotated csrf", rotated.csrf_value()),
        ];
        for (label, secret) in secrets {
            assert!(
                !diagnostics.contains(secret),
                "server diagnostics must not contain the {label}"
            );
        }
    }
    #[cfg(not(unix))]
    drop(server);
}

#[cfg(unix)]
#[tokio::test]
async fn fresh_login_after_restart_succeeds() {
    let root = TestRoot::create("restart-login");
    assert!(init(root.path()).succeeded());
    let (mut server, _origin, _client) = start_server(root.path()).await;
    let status = server.shutdown_with("TERM");
    assert!(status.success());
    drop(server);

    let (_restarted, origin, client) = start_server(root.path()).await;
    let cookies = login_at(&client, &origin, &origin).await;
    let response = client
        .get(format!("{origin}/api/auth/me"))
        .header("cookie", cookies.session.expect("session"))
        .send()
        .await
        .expect("me");
    assert_eq!(response.status().as_u16(), 200);
}
