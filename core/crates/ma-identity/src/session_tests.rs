//! Runtime tests for the trusted session authority (MA-IMP-03C-1).
//!
//! Isolated temporary deployments and synthetic passwords. Async tests run on
//! a single-thread Tokio runtime to prove the runtime thread is not blocked.

use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::test_support::TestRoot;
use crate::{BootstrapRequest, DeploymentRoot, IdentityError, PasswordAuthority};

const PASS: &str = "correct horse battery staple";
const OTHER_PASS: &str = "another entirely different phrase";
const AUDIENCE: &str = "memory-atlas";
const CLIENT: &str = "127.0.0.1";

fn authority(tag: &str) -> (TestRoot, PasswordAuthority) {
    let root = TestRoot::create(tag);
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    authority
        .bootstrap_first_account(&BootstrapRequest::new(
            "Ada Lovelace",
            "ada@example.test",
            PASS,
            None,
        ))
        .expect("bootstrap");
    (root, authority)
}

#[tokio::test(flavor = "current_thread")]
async fn async_login_resolves_trusted_human_context() {
    let (_root, authority) = authority("async-login");
    let issued = authority
        .login_async("ada@example.test", PASS, Some(CLIENT), AUDIENCE)
        .await
        .expect("login");
    assert_eq!(issued.context().audience(), AUDIENCE);
    assert!(matches!(
        issued.context().principal(),
        crate::Principal::Human(_)
    ));
    let resolved = authority
        .resolve_session_async(issued.secret().expose_secret(), AUDIENCE)
        .await
        .expect("resolve");
    assert_eq!(resolved.session_id(), issued.session_id());
    assert_eq!(
        resolved.context().principal().principal_id(),
        issued.context().principal().principal_id()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn async_login_failures_are_generic() {
    let (_root, authority) = authority("async-failures");
    assert_eq!(
        authority
            .login_async("ada@example.test", OTHER_PASS, None, AUDIENCE)
            .await
            .unwrap_err(),
        IdentityError::InvalidCredentials
    );
    assert_eq!(
        authority
            .login_async("unknown@example.test", PASS, None, AUDIENCE)
            .await
            .unwrap_err(),
        IdentityError::InvalidCredentials
    );
    assert_eq!(
        authority
            .login_async("ada@example.test", PASS, None, "")
            .await
            .unwrap_err(),
        IdentityError::InvalidAudience
    );
}

#[tokio::test(flavor = "current_thread")]
async fn async_refresh_rotates_and_old_secret_fails() {
    let (_root, authority) = authority("async-refresh");
    let issued = authority
        .login_async("ada@example.test", PASS, None, AUDIENCE)
        .await
        .expect("login");
    let old = issued.secret().expose_secret().to_owned();
    let refreshed = authority
        .refresh_session_async(&old, AUDIENCE)
        .await
        .expect("refresh");
    assert_ne!(refreshed.secret().expose_secret(), old);
    assert_eq!(
        authority
            .resolve_session_async(&old, AUDIENCE)
            .await
            .unwrap_err(),
        IdentityError::InvalidCredentials
    );
    authority
        .resolve_session_async(refreshed.secret().expose_secret(), AUDIENCE)
        .await
        .expect("new secret resolves");
}

#[tokio::test(flavor = "current_thread")]
async fn async_logout_revokes_the_session() {
    let (_root, authority) = authority("async-logout");
    let issued = authority
        .login_async("ada@example.test", PASS, None, AUDIENCE)
        .await
        .expect("login");
    let secret = issued.secret().expose_secret().to_owned();
    authority.logout_async(&secret).await.expect("logout");
    assert_eq!(
        authority
            .resolve_session_async(&secret, AUDIENCE)
            .await
            .unwrap_err(),
        IdentityError::InvalidCredentials
    );
}

#[tokio::test(flavor = "current_thread")]
async fn async_session_work_keeps_the_runtime_responsive() {
    let (_root, authority) = authority("async-responsive");
    let login = authority.login_async("ada@example.test", PASS, None, AUDIENCE);
    tokio::pin!(login);
    let mut ticks = 0u32;
    let start = Instant::now();
    loop {
        tokio::select! {
            result = &mut login => {
                result.expect("login");
                break;
            }
            _ = tokio::time::sleep(Duration::from_millis(1)) => {
                ticks += 1;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "login did not finish"
        );
    }
    assert!(
        ticks >= 1,
        "the runtime progressed {ticks} times during login"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn maintenance_runs_through_the_authority() {
    let (_root, authority) = authority("maintenance");
    let report = authority.maintain(10).expect("maintenance");
    assert!(report.sessions_removed <= 10);
    assert!(report.rate_limits_removed <= 10);
}

#[test]
fn invalid_presented_secret_fails_generically() {
    let (_root, authority) = authority("invalid-secret");
    assert_eq!(
        authority
            .resolve_session("not-a-secret", AUDIENCE)
            .unwrap_err(),
        IdentityError::InvalidCredentials
    );
}

#[test]
fn session_listing_works_through_the_authority() {
    let (_root, authority) = authority("authority-list");
    let issued = authority
        .login("ada@example.test", PASS, None, AUDIENCE)
        .expect("login");
    let listed = authority
        .list_sessions(issued.secret().expose_secret())
        .expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].session_id, issued.session_id());
}

#[test]
fn ten_session_capacity_is_enforced_through_the_authority() {
    let (_root, authority) = authority("authority-capacity");
    let mut issued = Vec::new();
    for _ in 0..11 {
        issued.push(
            authority
                .login("ada@example.test", PASS, None, AUDIENCE)
                .expect("login"),
        );
    }
    let listed = authority
        .list_sessions(issued[10].secret().expose_secret())
        .expect("list");
    assert_eq!(listed.len(), crate::session::MAX_ACTIVE_SESSIONS);
    assert!(matches!(
        authority.resolve_session(issued[0].secret().expose_secret(), AUDIENCE),
        Err(IdentityError::InvalidCredentials)
    ));
}

#[test]
fn issued_session_debug_redacts_the_secret() {
    let (_root, authority) = authority("redaction");
    let issued = authority
        .login("ada@example.test", PASS, None, AUDIENCE)
        .expect("login");
    let rendered = format!("{issued:?} {issued:#?}");
    assert!(!rendered.contains(issued.secret().expose_secret()));
    assert!(rendered.contains("redacted"));
}

#[test]
fn protected_audit_failure_rolls_back_session_issuance() {
    let (root, authority) = authority("session-audit");
    let connection =
        rusqlite::Connection::open(root.path().join("accounts.sqlite3")).expect("raw connection");
    connection
        .execute_batch(
            "CREATE TRIGGER forced_audit_failure BEFORE INSERT ON accounts_audit_events \
             BEGIN SELECT RAISE(ABORT, 'forced audit failure'); END;",
        )
        .expect("trigger");
    assert_eq!(
        authority
            .login("ada@example.test", PASS, None, AUDIENCE)
            .unwrap_err(),
        IdentityError::AuditFailure
    );
    let sessions: i64 = connection
        .query_row("SELECT count(*) FROM user_sessions", [], |row| row.get(0))
        .expect("count");
    assert_eq!(sessions, 0);
}

#[test]
fn disabled_user_cannot_obtain_a_session() {
    let (root, authority) = authority("disabled-login");
    let connection =
        rusqlite::Connection::open(root.path().join("accounts.sqlite3")).expect("raw connection");
    connection
        .execute("UPDATE users SET status = 'disabled'", [])
        .expect("disable");
    assert_eq!(
        authority
            .login("ada@example.test", PASS, None, AUDIENCE)
            .unwrap_err(),
        IdentityError::InvalidCredentials
    );
    let sessions: i64 = connection
        .query_row("SELECT count(*) FROM user_sessions", [], |row| row.get(0))
        .expect("count");
    assert_eq!(sessions, 0);
}

#[test]
fn session_secrets_are_random_and_only_digests_are_stored() {
    let (root, authority) = authority("secret-at-rest");
    let first = authority
        .login("ada@example.test", PASS, None, AUDIENCE)
        .expect("first login");
    let second = authority
        .login("ada@example.test", PASS, None, AUDIENCE)
        .expect("second login");
    assert_ne!(
        first.secret().expose_secret(),
        second.secret().expose_secret()
    );
    let connection =
        rusqlite::Connection::open(root.path().join("accounts.sqlite3")).expect("raw connection");
    for issued in [&first, &second] {
        let stored: String = connection
            .query_row(
                "SELECT token_hash FROM user_sessions WHERE session_id = ?1",
                rusqlite::params![issued.session_id()],
                |row| row.get(0),
            )
            .expect("stored digest");
        assert_eq!(stored, issued.secret().digest());
        assert_ne!(stored, issued.secret().expose_secret());
    }
}

fn raw_material(connection: &rusqlite::Connection) -> String {
    connection
        .query_row(
            "SELECT secret_material FROM user_credentials ORDER BY credential_id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("credential material")
}

#[test]
fn login_persists_a_verified_credential_upgrade() {
    let (root, authority) = authority("login-upgrade");
    drop(authority);
    let raised =
        ma_accounts::PasswordPolicy::with_upgrade_target(ma_accounts::ARGON2_MEMORY_KIB * 2, 3, 1)
            .expect("raised policy");
    let authority =
        PasswordAuthority::open_with(root.path(), raised, 2).expect("open with raised policy");
    let issued = authority
        .login("ada@example.test", PASS, None, AUDIENCE)
        .expect("login");
    let connection =
        rusqlite::Connection::open(root.path().join("accounts.sqlite3")).expect("raw connection");
    let material = raw_material(&connection);
    assert!(material.contains(&format!("m={},t=3,p=1", ma_accounts::ARGON2_MEMORY_KIB * 2)));
    // The original password remains valid and the issued session still works.
    authority
        .authenticate("ada@example.test", PASS)
        .expect("original password");
    authority
        .resolve_session(issued.secret().expose_secret(), AUDIENCE)
        .expect("session valid");
    let audits: i64 = connection
        .query_row(
            "SELECT count(*) FROM accounts_audit_events WHERE event_type = 'auth.password.upgraded'",
            [],
            |row| row.get(0),
        )
        .expect("audit count");
    assert_eq!(audits, 1);
}

#[test]
fn login_upgrade_rolls_back_with_the_session_on_audit_failure() {
    let (root, authority) = authority("login-upgrade-rollback");
    drop(authority);
    let raised =
        ma_accounts::PasswordPolicy::with_upgrade_target(ma_accounts::ARGON2_MEMORY_KIB * 2, 3, 1)
            .expect("raised policy");
    let authority =
        PasswordAuthority::open_with(root.path(), raised, 2).expect("open with raised policy");
    let connection =
        rusqlite::Connection::open(root.path().join("accounts.sqlite3")).expect("raw connection");
    let before = raw_material(&connection);
    connection
        .execute_batch(
            "CREATE TRIGGER forced_audit_failure BEFORE INSERT ON accounts_audit_events \
             BEGIN SELECT RAISE(ABORT, 'forced audit failure'); END;",
        )
        .expect("trigger");
    assert_eq!(
        authority
            .login("ada@example.test", PASS, None, AUDIENCE)
            .unwrap_err(),
        IdentityError::AuditFailure
    );
    assert_eq!(raw_material(&connection), before, "upgrade rolled back");
    let sessions: i64 = connection
        .query_row("SELECT count(*) FROM user_sessions", [], |row| row.get(0))
        .expect("session count");
    assert_eq!(sessions, 0, "session rolled back");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_refresh_has_exactly_one_winner() {
    let (root, authority) = authority("refresh-race");
    let issued = authority
        .login("ada@example.test", PASS, None, AUDIENCE)
        .expect("login");
    let old = issued.secret().expose_secret().to_owned();
    let authority = Arc::new(authority);
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let mut handles = Vec::new();
    for _ in 0..2 {
        let authority = Arc::clone(&authority);
        let barrier = Arc::clone(&barrier);
        let old = old.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            authority.refresh_session_async(&old, AUDIENCE).await
        }));
    }
    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.expect("join"));
    }
    assert_eq!(
        results.iter().filter(|result| result.is_ok()).count(),
        1,
        "exactly one refresh must win: {results:?}"
    );
    let winner = results
        .iter()
        .find_map(|result| result.as_ref().ok())
        .expect("winner");
    assert_eq!(
        winner.expires_at(),
        issued.expires_at(),
        "absolute expiration must not change"
    );
    authority
        .resolve_session(winner.secret().expose_secret(), AUDIENCE)
        .expect("winning session stays valid");
    assert!(matches!(
        authority.resolve_session(&old, AUDIENCE),
        Err(IdentityError::InvalidCredentials)
    ));
    let connection =
        rusqlite::Connection::open(root.path().join("accounts.sqlite3")).expect("raw connection");
    let rotations: i64 = connection
        .query_row(
            "SELECT count(*) FROM accounts_audit_events WHERE event_type = 'auth.session.refresh'",
            [],
            |row| row.get(0),
        )
        .expect("rotation audit count");
    assert_eq!(rotations, 1, "no duplicate successful rotation audit");
}

#[test]
fn counter_storage_failure_prevents_authentication() {
    let (root, authority) = authority("counter-failure");
    let connection =
        rusqlite::Connection::open(root.path().join("accounts.sqlite3")).expect("raw connection");
    // One failed login records a durable email counter.
    let _ = authority.login("ada@example.test", OTHER_PASS, None, AUDIENCE);
    connection
        .execute_batch(
            "CREATE TRIGGER forced_counter_failure BEFORE DELETE ON auth_rate_limits \
             BEGIN SELECT RAISE(ABORT, 'forced counter failure'); END;",
        )
        .expect("trigger");
    assert!(
        authority
            .login("ada@example.test", PASS, None, AUDIENCE)
            .is_err(),
        "counter settlement failure must fail the login"
    );
    let sessions: i64 = connection
        .query_row("SELECT count(*) FROM user_sessions", [], |row| row.get(0))
        .expect("count");
    assert_eq!(sessions, 0, "no session may survive a settlement failure");
}
