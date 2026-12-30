//! Binary lifecycle test for the MA-MVP-D backup tooling.
//!
//! Spawns the actual `ma-auth` binary against an isolated temporary
//! deployment: init, backup, verify, restore, then serve the restored
//! deployment and require a healthy response. A tampered backup copy must
//! fail verification with a nonzero exit. Synthetic credentials only.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PASSWORD: &str = "synthetic backup lifecycle passphrase";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn create(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join("ma-backup-lifecycle");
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

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn isolated_command() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ma-auth"));
    for name in [
        "DATABASE_URL",
        "MEMORY_ATLAS_DEPLOYMENT_ROOT",
        "MEMORY_ATLAS_DATA_ROOT",
        "MVP03A_AI_BASE_URL",
        "AI_BASE_URL",
    ] {
        command.env_remove(name);
    }
    command
}

/// Runs the binary to completion. Outputs are small, so reading them after
/// writing stdin cannot deadlock. Every child here terminates on its own.
fn run(arguments: &[&std::ffi::OsStr], stdin: Option<&str>) -> (bool, String, String) {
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
    let output = child.wait_with_output().expect("wait for ma-auth");
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn run_with_paths(parts: &[&str]) -> (bool, String, String) {
    let arguments: Vec<&std::ffi::OsStr> = parts.iter().map(std::ffi::OsStr::new).collect();
    run(&arguments, None)
}

struct ServerGuard {
    child: std::process::Child,
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral");
    listener.local_addr().expect("address").port()
}

#[test]
fn offline_recovery_preserves_identity_and_requires_backup() {
    use ma_identity::{DeploymentRoot, PasswordAuthority};
    use std::ffi::OsStr;
    let fixture = TempDir::create("recovery");
    let root = fixture.path().join("deployment");
    let backup = fixture.path().join("snapshot");
    let old = "first@example.org";
    let new = "replacement@example.org";
    let replacement = "second synthetic test passphrase";
    let (ok, _, error) = run(
        &[
            OsStr::new("init"),
            OsStr::new("--data-root"),
            root.as_os_str(),
            OsStr::new("--full-name"),
            OsStr::new("Fixture"),
            OsStr::new("--email"),
            OsStr::new(old),
        ],
        Some(PASSWORD),
    );
    assert!(ok, "{error}");
    let deployment = DeploymentRoot::for_test(root.clone());
    let authority = PasswordAuthority::open(&deployment).unwrap();
    let original = authority.authenticate(old, PASSWORD).unwrap();
    let note = root.join("repositories/fixture/memories/test.md");
    std::fs::create_dir_all(note.parent().unwrap()).unwrap();
    std::fs::write(&note, "fixture note").unwrap();
    let recover = || {
        run(
            &[
                OsStr::new("recover"),
                OsStr::new("--data-root"),
                root.as_os_str(),
                OsStr::new("--email"),
                OsStr::new(new),
                OsStr::new("--out"),
                backup.as_os_str(),
            ],
            Some(replacement),
        )
    };
    assert!(!recover().0);
    assert!(!backup.exists());
    drop(authority);
    std::fs::write(&backup, "occupied").unwrap();
    assert!(!recover().0);
    std::fs::remove_file(&backup).unwrap();
    let db = || rusqlite::Connection::open(root.join("accounts.sqlite3")).unwrap();
    db().execute_batch(
        "INSERT INTO user_sessions(session_id,user_id,token_hash,auth_method,created_at,
          expires_at,idle_expires_at,last_used_at)
         SELECT 'fixture',user_id,lower(hex(randomblob(32))),'password',created_at,
          created_at,created_at,created_at FROM users;
         INSERT INTO password_reset_tokens(reset_id,user_id,token_hash,created_at,expires_at)
         SELECT 'future',user_id,lower(hex(randomblob(32))),
         '2999-01-01T00:00:00Z','2999-01-02T00:00:00Z' FROM users;",
    )
    .unwrap();
    let revoked = || {
        db().query_row(
            "SELECT revoked_at IS NOT NULL FROM user_sessions WHERE session_id='fixture'",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap()
    };
    assert!(!recover().0);
    assert!(!revoked());
    std::fs::rename(&backup, fixture.path().join("failed-attempt")).unwrap();
    db().execute_batch("DELETE FROM password_reset_tokens WHERE reset_id='future'")
        .unwrap();
    let before = PasswordAuthority::open(&deployment).unwrap();
    assert!(before.authenticate(old, PASSWORD).is_ok());
    drop(before);
    let (ok, _, error) = recover();
    assert!(ok, "{error}");
    assert!(ma_server::backup::verify_backup(&backup).unwrap().passed);
    assert!(revoked());
    let after = PasswordAuthority::open(&deployment).unwrap();
    assert!(after.authenticate(old, PASSWORD).is_err());
    assert!(after.authenticate(new, PASSWORD).is_err());
    assert_eq!(
        after.authenticate(new, replacement).unwrap().user_id(),
        original.user_id()
    );
    assert_eq!(std::fs::read_to_string(note).unwrap(), "fixture note");
}

fn wait_for_health(port: u16) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let _ = write!(stream, "GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n");
            let mut body = String::new();
            if stream.read_to_string(&mut body).is_ok() && body.contains("200") {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn backup_verify_restore_then_serve_restored_deployment() {
    let fixture = TempDir::create("lifecycle");
    let root = fixture.path().join("deployment");
    std::fs::create_dir_all(&root).expect("deployment root");

    let (initialized, stdout, stderr) = run(
        &[
            std::ffi::OsStr::new("init"),
            std::ffi::OsStr::new("--data-root"),
            root.as_os_str(),
            std::ffi::OsStr::new("--full-name"),
            std::ffi::OsStr::new("Synthetic Operator"),
            std::ffi::OsStr::new("--email"),
            std::ffi::OsStr::new("synthetic@example.test"),
        ],
        Some(&format!("{PASSWORD}\n")),
    );
    assert!(initialized, "init failed: {stdout} {stderr}");
    assert!(!stdout.contains(PASSWORD) && !stderr.contains(PASSWORD));
    assert!(root.join("accounts.sqlite3").is_file());

    let backup = fixture.path().join("backup-out");
    let root_text = root.to_str().expect("utf-8 root");
    let backup_text = backup.to_str().expect("utf-8 backup");
    let (backed_up, stdout, stderr) = run_with_paths(&[
        "backup",
        "--data-root",
        root_text,
        "--out",
        backup_text,
        "--label",
        "MA-MVP-D-test",
    ]);
    assert!(backed_up, "backup failed: {stdout} {stderr}");
    assert!(stdout.contains("backup complete"), "stdout: {stdout}");
    assert!(backup.join("MANIFEST.tsv").is_file());
    assert!(!backup.join("vector-index").exists());

    let receipt_text =
        std::fs::read_to_string(backup.join("BACKUP-RECEIPT.json")).expect("receipt");
    let receipt: serde_json::Value = serde_json::from_str(&receipt_text).expect("receipt is json");
    assert_eq!(receipt["label"], "MA-MVP-D-test");
    assert_eq!(receipt["verdict"], "PASS");
    assert_eq!(receipt["excluded"], serde_json::json!(["vector-index"]));
    assert!(
        receipt["file_count"]
            .as_u64()
            .is_some_and(|count| count >= 1),
        "receipt file_count: {receipt}"
    );

    let (verified, stdout, stderr) = run_with_paths(&["verify-backup", "--backup", backup_text]);
    assert!(verified, "verify failed: {stdout} {stderr}");
    assert!(stdout.contains("PASS"), "stdout: {stdout}");

    // Restore into a fresh root and serve it.
    let restored = fixture.path().join("restored");
    let restored_text = restored.to_str().expect("utf-8 restored");
    let (restored_ok, stdout, stderr) = run_with_paths(&[
        "restore",
        "--backup",
        backup_text,
        "--data-root",
        restored_text,
    ]);
    assert!(restored_ok, "restore failed: {stdout} {stderr}");
    assert!(stdout.contains("restored"), "stdout: {stdout}");
    assert!(restored.join("accounts.sqlite3").is_file());

    let port = free_loopback_port();
    let origin = format!("http://127.0.0.1:{port}");
    let bind = format!("127.0.0.1:{port}");
    let mut command = isolated_command();
    command
        .args([
            std::ffi::OsStr::new("serve"),
            std::ffi::OsStr::new("--data-root"),
        ])
        .arg(&restored)
        .arg(std::ffi::OsStr::new("--bind"))
        .arg(&bind)
        .arg(std::ffi::OsStr::new("--origin"))
        .arg(&origin)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _guard = ServerGuard {
        child: command.spawn().expect("spawn restored ma-auth serve"),
    };
    assert!(
        wait_for_health(port),
        "restored deployment did not answer /health with 200"
    );

    // Tamper one backed-up file: verification must fail closed.
    let accounts_copy = backup.join("accounts.sqlite3");
    let mut bytes = std::fs::read(&accounts_copy).expect("backed-up accounts db");
    bytes.push(0xff);
    std::fs::write(&accounts_copy, bytes).expect("tamper backed-up db");
    let (verified, stdout, _stderr) = run_with_paths(&["verify-backup", "--backup", backup_text]);
    assert!(!verified, "tampered backup must not verify");
    assert!(stdout.contains("FAIL"), "stdout: {stdout}");

    // Restore into the occupied original root must be refused.
    let (restored_ok, _stdout, stderr) =
        run_with_paths(&["restore", "--backup", backup_text, "--data-root", root_text]);
    assert!(
        !restored_ok,
        "restore over a live deployment must be refused: {stderr}"
    );
}
