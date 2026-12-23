//! Runtime tests for the trusted password authority (MA-IMP-03B and R1).
//!
//! Every test uses an isolated temporary deployment and synthetic secrets. No
//! production database, user, or password is involved. Raw SQLite access is
//! used only to stage or inspect states that the production API deliberately
//! cannot create.

use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use ma_accounts::{PasswordPolicy, UserRow, ACCOUNTS_DB_FILENAME, ARGON2_MEMORY_KIB};
use rusqlite::{params, Connection};

use crate::test_support::{EnvGuard, TestRoot, ENV_LOCK};
use crate::{
    BootstrapRequest, DeploymentRoot, IdentityError, PasswordAuthority, PasswordExecutor,
    DEFAULT_DEPLOYMENT_AUDIENCE, DEPLOYMENT_AUDIENCE_ENV, DEPLOYMENT_ROOT_ENV,
    MAX_PASSWORD_WORKERS,
};

const PASS: &str = "correct horse battery staple";
const OTHER_PASS: &str = "another entirely different phrase";
/// Synthetic shape-valid PHC used only to simulate a concurrent replacement.
const REPLACEMENT_PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g";

fn raw(root: &Path) -> Connection {
    Connection::open(root.join(ACCOUNTS_DB_FILENAME)).expect("raw accounts connection")
}

fn raw_user(connection: &Connection) -> UserRow {
    connection
        .query_row(
            "SELECT user_id, principal_id, email, full_name, display_name, status, created_at, updated_at \
             FROM users ORDER BY user_id LIMIT 1",
            [],
            |row| {
                Ok(UserRow {
                    user_id: row.get(0)?,
                    principal_id: row.get(1)?,
                    email: row.get(2)?,
                    full_name: row.get(3)?,
                    display_name: row.get(4)?,
                    status: row.get(5)?,
                    created_at: row.get(6)?,
                    updated_at: row.get(7)?,
                })
            },
        )
        .expect("one user row")
}

fn raw_material(connection: &Connection) -> String {
    connection
        .query_row(
            "SELECT secret_material FROM user_credentials ORDER BY credential_id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .expect("one credential row")
}

fn count(connection: &Connection, table: &str) -> i64 {
    connection
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count rows")
}

fn bootstrap(authority: &PasswordAuthority) -> String {
    authority
        .bootstrap_first_account(&BootstrapRequest::new(
            "Ada Lovelace",
            "Ada@Example.Test",
            PASS,
            None,
        ))
        .expect("bootstrap first account")
        .user_id()
        .to_owned()
}

fn raised_policy() -> PasswordPolicy {
    PasswordPolicy::with_upgrade_target(ARGON2_MEMORY_KIB * 2, 3, 1).expect("raised policy")
}

#[test]
fn deployment_root_comes_from_process_configuration() {
    // The process environment is shared by every test in this binary.
    let _environment = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let configured = std::env::temp_dir().join("ma-03b-env-root");
    {
        let _guard = EnvGuard::set(DEPLOYMENT_ROOT_ENV, &configured.to_string_lossy());
        let root = DeploymentRoot::from_environment().expect("configured root");
        assert_eq!(root.path(), configured.as_path());
    }
    {
        let _guard = EnvGuard::remove(DEPLOYMENT_ROOT_ENV);
        assert_eq!(
            DeploymentRoot::from_environment().unwrap_err(),
            IdentityError::DeploymentRootUnavailable
        );
    }
    {
        let _guard = EnvGuard::set(DEPLOYMENT_ROOT_ENV, "relative/path");
        assert_eq!(
            DeploymentRoot::from_environment().unwrap_err(),
            IdentityError::DeploymentRootInvalid
        );
    }
}

#[test]
fn audience_defaults_when_absent() {
    let _environment = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = TestRoot::create("audience-default");
    let _root_guard = EnvGuard::set(DEPLOYMENT_ROOT_ENV, &root.path().to_string_lossy());
    let _audience_guard = EnvGuard::remove(DEPLOYMENT_AUDIENCE_ENV);
    let deployment = DeploymentRoot::from_environment().expect("configured deployment");
    assert_eq!(deployment.audience(), DEFAULT_DEPLOYMENT_AUDIENCE);
    assert_eq!(deployment.audience(), "memory-atlas");
}

#[cfg(unix)]
fn non_unicode_audience() -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(vec![b'o', 0xff])
}

#[cfg(windows)]
fn non_unicode_audience() -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt;
    std::ffi::OsString::from_wide(&[0xD800])
}

#[test]
fn non_unicode_audience_fails_closed() {
    let _environment = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = TestRoot::create("audience-non-unicode");
    let _root_guard = EnvGuard::set(DEPLOYMENT_ROOT_ENV, &root.path().to_string_lossy());
    let _audience_guard = EnvGuard::set_os(DEPLOYMENT_AUDIENCE_ENV, non_unicode_audience());
    // A present value that is not Unicode is invalid configuration. It never
    // falls back to the default.
    assert_eq!(
        DeploymentRoot::from_environment().unwrap_err(),
        IdentityError::InvalidAudience
    );
}

#[test]
fn audience_configuration_is_validated_exactly() {
    let _environment = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = TestRoot::create("audience-validation");
    let _root_guard = EnvGuard::set(DEPLOYMENT_ROOT_ENV, &root.path().to_string_lossy());

    let long = "a".repeat(129);
    for invalid in [
        "",
        " memory-atlas",
        "memory-atlas ",
        "m\u{e9}mory",
        "memory\natlas",
        long.as_str(),
    ] {
        let _audience_guard = EnvGuard::set(DEPLOYMENT_AUDIENCE_ENV, invalid);
        assert_eq!(
            DeploymentRoot::from_environment().unwrap_err(),
            IdentityError::InvalidAudience,
            "{invalid:?}"
        );
    }

    // A valid custom audience is preserved exactly, never normalized.
    let _audience_guard = EnvGuard::set(DEPLOYMENT_AUDIENCE_ENV, "Custom-Service-2");
    let deployment = DeploymentRoot::from_environment().expect("valid custom audience");
    assert_eq!(deployment.audience(), "Custom-Service-2");
}

#[test]
fn deployment_association_predicate_requires_exact_path_and_audience() {
    let _environment = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let root = TestRoot::create("deployment-association");
    let _root_guard = EnvGuard::set(DEPLOYMENT_ROOT_ENV, &root.path().to_string_lossy());
    let _audience_guard = EnvGuard::set(DEPLOYMENT_AUDIENCE_ENV, "memory-atlas");
    let deployment = DeploymentRoot::from_environment().expect("configured deployment");
    let authority = PasswordAuthority::initialize(&deployment).expect("authority");

    assert!(authority.is_configured_for(&deployment));

    // The same path with a different audience is a different configuration.
    let other_audience = DeploymentRoot::for_test_with_audience(root.path(), "other-service");
    assert!(!authority.is_configured_for(&other_audience));

    // A different path with the same audience is a different configuration.
    let other_root = TestRoot::create("deployment-association-other");
    let other_path = DeploymentRoot::for_test_with_audience(other_root.path(), "memory-atlas");
    assert!(!authority.is_configured_for(&other_path));
}

#[test]
fn bootstrap_and_authenticate_roundtrip() {
    let root = TestRoot::create("roundtrip");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    let user_id = bootstrap(&authority);

    let authenticated = authority
        .authenticate("ada@example.test", PASS)
        .expect("authenticate");
    assert_eq!(authenticated.user_id(), user_id);
    assert_eq!(
        authenticated.principal().principal_id().as_str(),
        format!("human:{user_id}")
    );

    assert_eq!(
        authority.authenticate("ada@example.test", OTHER_PASS),
        Err(IdentityError::InvalidCredentials)
    );
    let error = authority
        .authenticate("ada@example.test", OTHER_PASS)
        .unwrap_err();
    let rendered = format!("{error:?} {error}");
    assert!(!rendered.contains(OTHER_PASS));
    assert!(!rendered.contains("argon2"));
    assert_eq!(
        authority.authenticate("unknown@example.test", PASS),
        Err(IdentityError::InvalidCredentials)
    );
}

#[test]
fn disabled_account_fails_authentication() {
    let root = TestRoot::create("disabled");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    let connection = raw(root.path());
    connection
        .execute(
            "UPDATE users SET status = 'disabled' WHERE status = 'active'",
            [],
        )
        .expect("disable user");
    assert_eq!(
        authority.authenticate("ada@example.test", PASS),
        Err(IdentityError::InvalidCredentials)
    );
}

#[test]
fn missing_or_revoked_credentials_fail_authentication() {
    let root = TestRoot::create("missing");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    let connection = raw(root.path());
    connection
        .execute(
            "UPDATE user_credentials SET revoked_at = '2030-01-01T00:00:00Z'",
            [],
        )
        .expect("revoke credential");
    assert_eq!(
        authority.authenticate("ada@example.test", PASS),
        Err(IdentityError::InvalidCredentials)
    );
    connection
        .execute("DELETE FROM user_credentials", [])
        .expect("remove credential");
    assert_eq!(
        authority.authenticate("ada@example.test", PASS),
        Err(IdentityError::InvalidCredentials)
    );
}

#[test]
fn malformed_stored_credential_cannot_authenticate() {
    let root = TestRoot::create("malformed");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    let connection = raw(root.path());
    let material = raw_material(&connection);
    let shape_only = material.replace("m=19456,t=2,p=1", "m=1024,t=2,p=1");
    connection
        .execute(
            "UPDATE user_credentials SET secret_material = ?1",
            params![shape_only],
        )
        .expect("replace with below-floor credential");
    assert_eq!(
        authority.authenticate("ada@example.test", PASS),
        Err(IdentityError::InvalidCredentials)
    );
}

#[test]
fn repeated_bootstrap_is_rejected() {
    let root = TestRoot::create("repeat");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    assert_eq!(
        authority
            .bootstrap_first_account(&BootstrapRequest::new(
                "Grace Hopper",
                "grace@example.test",
                PASS,
                None
            ))
            .unwrap_err(),
        IdentityError::BootstrapAlreadyCompleted
    );
    drop(authority);
    let reopened = PasswordAuthority::open(&deployment).expect("reopen");
    assert_eq!(
        reopened
            .bootstrap_first_account(&BootstrapRequest::new(
                "Grace Hopper",
                "grace@example.test",
                PASS,
                None
            ))
            .unwrap_err(),
        IdentityError::BootstrapAlreadyCompleted
    );
}

#[test]
fn initialize_refuses_unrelated_deployment_state() {
    let root = TestRoot::create("unsafe-root");
    let marker = root.path().join("existing-repository");
    std::fs::write(&marker, b"keep").expect("write marker");
    assert_eq!(
        PasswordAuthority::initialize(&DeploymentRoot::for_test(root.path())).unwrap_err(),
        IdentityError::InitializationRootUnsafe
    );
    assert_eq!(std::fs::read(&marker).expect("marker survives"), b"keep");
}

#[test]
fn initialize_refuses_a_deployment_that_already_has_an_accounts_database() {
    let root = TestRoot::create("already");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    drop(authority);
    assert_eq!(
        PasswordAuthority::initialize(&deployment).unwrap_err(),
        IdentityError::BootstrapAlreadyCompleted
    );
}

#[test]
fn bootstrap_audit_has_no_fabricated_actor_and_no_secret_material() {
    let root = TestRoot::create("audit");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    let connection = raw(root.path());
    let (event_type, actor_user, actor_principal, details): (
        String,
        Option<String>,
        Option<String>,
        String,
    ) = connection
        .query_row(
            "SELECT event_type, actor_user_id, actor_principal_id, details \
             FROM accounts_audit_events",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("bootstrap audit row");
    assert_eq!(event_type, "auth.bootstrap");
    assert_eq!(actor_user, None);
    assert_eq!(actor_principal, None);
    assert!(!details.contains("$argon2"));
    assert!(!details.contains(PASS));
}

#[test]
fn bootstrap_creates_no_repository_organization_or_session() {
    let root = TestRoot::create("scope");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    let connection = raw(root.path());
    for table in [
        "organizations",
        "organization_memberships",
        "teams",
        "team_memberships",
        "repositories",
        "user_sessions",
        "integrations",
        "invites",
        "password_reset_tokens",
    ] {
        assert_eq!(count(&connection, table), 0, "{table} must remain empty");
    }
}

#[test]
fn authenticated_result_issues_no_session() {
    let root = TestRoot::create("no-session");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    authority
        .authenticate("ada@example.test", PASS)
        .expect("authenticate");
    let connection = raw(root.path());
    assert_eq!(count(&connection, "user_sessions"), 0);
    assert_eq!(count(&connection, "password_reset_tokens"), 0);
}

#[test]
fn bootstrap_outcome_and_request_debug_are_sanitized() {
    let request = BootstrapRequest::new("Ada Lovelace", "ada@example.test", PASS, None);
    let rendered = format!("{request:?}");
    assert!(rendered.contains("<redacted>"));
    assert!(!rendered.contains(PASS));

    let root = TestRoot::create("sanitized");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    let outcome = authority
        .bootstrap_first_account(&request)
        .expect("bootstrap");
    let rendered = format!("{outcome:?}");
    assert!(!rendered.contains("argon2"));
    assert!(!rendered.contains(PASS));
}

#[test]
fn executor_bounds_concurrency_and_releases_capacity() {
    let executor = PasswordExecutor::new(2).expect("executor");
    assert_eq!(executor.available(), 2);
    let (release, released) = mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));

    let first = {
        let released = Arc::clone(&released);
        executor
            .submit(move || {
                let _ = released.lock().expect("lock").recv();
                1
            })
            .expect("first job")
    };
    let second = {
        let released = Arc::clone(&released);
        executor
            .submit(move || {
                let _ = released.lock().expect("lock").recv();
                2
            })
            .expect("second job")
    };
    assert_eq!(executor.available(), 0);
    assert!(matches!(
        executor.submit(|| 3),
        Err(IdentityError::WorkerCapacityUnavailable)
    ));
    release.send(()).expect("release one");
    release.send(()).expect("release two");
    assert_eq!(first.wait().expect("first result"), 1);
    assert_eq!(second.wait().expect("second result"), 2);
    // Capacity is released before each result is delivered.
    assert_eq!(executor.available(), 2);

    assert!(PasswordExecutor::new(0).is_err());
    assert!(PasswordExecutor::new(MAX_PASSWORD_WORKERS + 1).is_err());
}

#[test]
fn executor_timeout_path_fails_closed_then_capacity_returns() {
    let executor = PasswordExecutor::new(1).expect("executor");
    let job = executor
        .submit(|| {
            std::thread::sleep(Duration::from_millis(80));
            9
        })
        .expect("submit");
    assert_eq!(
        job.wait_timeout(Duration::from_millis(10)).unwrap_err(),
        IdentityError::PasswordExecutionTimedOut
    );
    assert_eq!(
        executor.available(),
        0,
        "capacity stays held by the running job"
    );
    for _ in 0..1000 {
        if executor.available() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(executor.available(), 1);
}

#[test]
fn abandoned_work_releases_capacity_even_on_panic() {
    let executor = PasswordExecutor::new(1).expect("executor");
    let job = executor
        .submit(|| {
            std::thread::sleep(Duration::from_millis(80));
        })
        .expect("submit");
    drop(job);
    assert_eq!(executor.available(), 0, "capacity held after abandonment");
    for _ in 0..1000 {
        if executor.available() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(executor.available(), 1);

    let panicking = executor
        .submit(|| -> u8 { panic!("worker panic") })
        .expect("submit");
    assert_eq!(
        panicking.wait().unwrap_err(),
        IdentityError::PasswordExecutionFailed
    );
    assert_eq!(executor.available(), 1, "capacity released after panic");
    let next = executor.submit(|| 5u8).expect("submit");
    assert_eq!(next.wait().expect("works after panic"), 5);
}

#[test]
fn executor_runs_jobs_off_the_calling_thread() {
    let executor = PasswordExecutor::new(1).expect("executor");
    let caller = std::thread::current().name().map(str::to_owned);
    let worker = executor
        .run(|| std::thread::current().name().map(str::to_owned))
        .expect("run");
    assert!(worker
        .as_deref()
        .unwrap_or_default()
        .starts_with("ma-password"));
    assert_ne!(caller, worker);
}

#[test]
fn executor_completion_orders_before_capacity_release() {
    let executor = PasswordExecutor::new(1).expect("executor");
    for expected in 0..500u32 {
        let job = executor.submit(move || expected).expect("submit");
        assert_eq!(job.wait().expect("result"), expected);
        // No retry loop: observing the result implies the slot is already free.
        assert_eq!(
            executor.available(),
            1,
            "capacity must be released before the result is observable"
        );
    }
    assert_eq!(executor.outstanding(), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn executor_async_completion_orders_before_capacity_release() {
    let root = TestRoot::create("async-completion-order");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    for _ in 0..20 {
        authority
            .authenticate_async("ada@example.test", PASS)
            .await
            .expect("authentication");
        assert_eq!(
            authority.test_outstanding(),
            0,
            "async completion must observe released capacity"
        );
    }
}

#[test]
fn executor_capacity_accounting_returns_exactly_to_capacity() {
    let executor = PasswordExecutor::new(2).expect("executor");
    for _ in 0..50 {
        let first = executor.submit(|| 1u8).expect("submit");
        let second = executor.submit(|| 2u8).expect("submit");
        assert_eq!(first.wait().unwrap() + second.wait().unwrap(), 3);
        assert_eq!(
            executor.available(),
            2,
            "no leaked or double-released slots"
        );
    }
    assert_eq!(executor.outstanding(), 0);
}

#[test]
fn executor_drop_joins_work_without_deadlock() {
    let executor = PasswordExecutor::new(1).expect("executor");
    let finished = Arc::new(Mutex::new(false));
    let flag = Arc::clone(&finished);
    let job = executor
        .submit(move || {
            std::thread::sleep(Duration::from_millis(50));
            *flag.lock().expect("lock") = true;
        })
        .expect("submit");
    drop(job);
    drop(executor);
    assert!(
        *finished.lock().expect("lock"),
        "shutdown joined the worker after the job finished"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn async_runtime_stays_responsive_while_password_work_runs() {
    let executor = PasswordExecutor::new(1).expect("executor");
    let job = executor
        .submit(|| {
            std::thread::sleep(Duration::from_millis(120));
            7
        })
        .expect("submit");
    let start = Instant::now();
    tokio::time::sleep(Duration::from_millis(10)).await;
    assert!(
        start.elapsed() < Duration::from_millis(100),
        "the async runtime thread was blocked by password work"
    );
    assert_eq!(job.wait().expect("job result"), 7);
}

#[test]
fn open_fails_closed_without_a_store() {
    let root = TestRoot::create("missing-store");
    assert_eq!(
        PasswordAuthority::open(&DeploymentRoot::for_test(root.path())).unwrap_err(),
        IdentityError::AccountsUnavailable
    );
}

#[test]
fn second_authority_on_one_root_fails_closed() {
    let root = TestRoot::create("one-writer");
    let deployment = DeploymentRoot::for_test(root.path());
    let _authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    assert_eq!(
        PasswordAuthority::open(&deployment).unwrap_err(),
        IdentityError::AccountsUnavailable
    );
}

#[test]
fn fresh_deployment_has_no_account_before_bootstrap() {
    let root = TestRoot::create("fresh");
    let deployment = DeploymentRoot::for_test(root.path());
    let _authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    let connection = raw(root.path());
    assert_eq!(count(&connection, "users"), 0);
    assert_eq!(count(&connection, "user_credentials"), 0);
}

#[test]
fn raised_policy_upgrades_the_credential_with_a_fresh_salt() {
    let root = TestRoot::create("upgrade");
    let user_id = {
        let deployment = DeploymentRoot::for_test(root.path());
        let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
        bootstrap(&authority)
    };
    let connection = raw(root.path());
    let before = raw_material(&connection);
    let authority =
        PasswordAuthority::open_with(root.path(), raised_policy(), 2).expect("open raised");
    authority
        .authenticate("ada@example.test", PASS)
        .expect("authenticate and upgrade");
    let after = raw_material(&connection);
    assert_ne!(before, after);
    assert!(after.contains(&format!("m={},t=3,p=1", ARGON2_MEMORY_KIB * 2)));
    let record = authority
        .test_active_credential(&user_id)
        .expect("read")
        .expect("record");
    let verified = record
        .verify_and_prepare_upgrade(PASS, &raised_policy())
        .expect("verify")
        .expect("verified");
    assert!(!verified.needs_upgrade());
    let upgraded_audits: i64 = connection
        .query_row(
            "SELECT count(*) FROM accounts_audit_events WHERE event_type = 'auth.password.upgraded'",
            [],
            |row| row.get(0),
        )
        .expect("audit count");
    assert_eq!(upgraded_audits, 1);
    authority
        .authenticate("ada@example.test", PASS)
        .expect("re-authenticate");
}

#[test]
fn concurrent_credential_replacement_invalidates_a_stale_verification() {
    let root = TestRoot::create("stale");
    let user_id = {
        let deployment = DeploymentRoot::for_test(root.path());
        let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
        bootstrap(&authority)
    };
    let connection = raw(root.path());
    let authority =
        PasswordAuthority::open_with(root.path(), raised_policy(), 2).expect("open raised");
    let user = authority.test_user(&user_id).expect("user");
    let record = authority
        .test_active_credential(&user_id)
        .expect("read")
        .expect("record");
    let verified = record
        .verify_and_prepare_upgrade(PASS, &raised_policy())
        .expect("verify")
        .expect("verified");
    assert!(verified.needs_upgrade());

    connection
        .execute(
            "UPDATE user_credentials SET secret_material = ?1",
            params![REPLACEMENT_PHC],
        )
        .expect("replace credential");

    assert_eq!(
        authority.test_finish_verification(user, record, verified),
        Err(IdentityError::InvalidCredentials)
    );
    assert_eq!(raw_material(&connection), REPLACEMENT_PHC);
}

#[test]
fn account_disablement_invalidates_a_verified_result() {
    let root = TestRoot::create("disable-race");
    let user_id = {
        let deployment = DeploymentRoot::for_test(root.path());
        let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
        bootstrap(&authority)
    };
    let connection = raw(root.path());
    let authority =
        PasswordAuthority::open_with(root.path(), raised_policy(), 2).expect("open raised");
    let user = authority.test_user(&user_id).expect("user");
    let record = authority
        .test_active_credential(&user_id)
        .expect("read")
        .expect("record");
    let verified = record
        .verify_and_prepare_upgrade(PASS, &raised_policy())
        .expect("verify")
        .expect("verified");
    connection
        .execute("UPDATE users SET status = 'disabled'", [])
        .expect("disable user");
    assert_eq!(
        authority.test_finish_verification(user, record, verified),
        Err(IdentityError::InvalidCredentials)
    );
}

#[test]
fn upgrade_audit_failure_rolls_back_the_credential() {
    let root = TestRoot::create("audit-rollback");
    let user_id = {
        let deployment = DeploymentRoot::for_test(root.path());
        let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
        bootstrap(&authority)
    };
    let connection = raw(root.path());
    let before = raw_material(&connection);
    let authority =
        PasswordAuthority::open_with(root.path(), raised_policy(), 2).expect("open raised");
    let user = authority.test_user(&user_id).expect("user");
    let record = authority
        .test_active_credential(&user_id)
        .expect("read")
        .expect("record");
    let verified = record
        .verify_and_prepare_upgrade(PASS, &raised_policy())
        .expect("verify")
        .expect("verified");
    connection
        .execute_batch(
            "CREATE TRIGGER forced_audit_failure BEFORE INSERT ON accounts_audit_events \
             BEGIN SELECT RAISE(ABORT, 'forced audit failure'); END;",
        )
        .expect("install audit failure");
    assert_eq!(
        authority.test_finish_verification(user, record, verified),
        Err(IdentityError::AuditFailure)
    );
    assert_eq!(raw_material(&connection), before);
}

#[test]
fn bootstrap_enforces_password_creation_policy() {
    let root = TestRoot::create("bootstrap-policy");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    let cases = [
        ("a".repeat(14), IdentityError::PasswordTooShort),
        ("a".repeat(129), IdentityError::PasswordTooLong),
        ("000000000000000".to_owned(), IdentityError::PasswordBlocked),
    ];
    for (password, expected) in cases {
        assert_eq!(
            authority
                .bootstrap_first_account(&BootstrapRequest::new(
                    "Ada Lovelace",
                    "ada@example.test",
                    &password,
                    None
                ))
                .unwrap_err(),
            expected
        );
    }
    // The deployment is still uninitialized after every rejection.
    bootstrap(&authority);
}

#[test]
fn upgrade_is_bound_to_the_verified_password() {
    let root = TestRoot::create("upgrade-binding");
    let user_id = {
        let deployment = DeploymentRoot::for_test(root.path());
        let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
        bootstrap(&authority)
    };
    let authority =
        PasswordAuthority::open_with(root.path(), raised_policy(), 2).expect("open raised");
    let user = authority.test_user(&user_id).expect("user");
    let record = authority
        .test_active_credential(&user_id)
        .expect("read")
        .expect("record");
    let verified = record
        .verify_and_prepare_upgrade(PASS, &raised_policy())
        .expect("verify")
        .expect("verified");
    assert!(verified.needs_upgrade());
    // A different password never verifies against the same credential, so it
    // cannot produce an upgrade capability.
    assert!(record
        .verify_and_prepare_upgrade(OTHER_PASS, &raised_policy())
        .expect("verify")
        .is_none());

    authority
        .test_finish_verification(user, record, verified)
        .expect("apply upgrade");
    authority
        .authenticate("ada@example.test", PASS)
        .expect("the original password still authenticates");
    assert_eq!(
        authority.authenticate("ada@example.test", OTHER_PASS),
        Err(IdentityError::InvalidCredentials)
    );
}

#[cfg(unix)]
#[test]
fn symlink_deployment_root_is_rejected_without_touching_its_target() {
    use std::os::unix::fs::symlink;

    let root = TestRoot::create("symlink-root");
    let target = root.path().join("target");
    std::fs::create_dir(&target).expect("target");
    let link = root.path().join("link");
    symlink(&target, &link).expect("symlink");
    assert_eq!(
        PasswordAuthority::initialize(&DeploymentRoot::for_test(&link)).unwrap_err(),
        IdentityError::InitializationRootUnsafe
    );
    assert!(
        !target.join("accounts.sqlite3").exists(),
        "no database in the target"
    );
    assert!(
        !target.join(".state").exists(),
        "no lock directory in the target"
    );

    let dangling = root.path().join("dangling");
    symlink(root.path().join("missing"), &dangling).expect("dangling symlink");
    assert_eq!(
        PasswordAuthority::initialize(&DeploymentRoot::for_test(&dangling)).unwrap_err(),
        IdentityError::InitializationRootUnsafe
    );
    assert!(!root.path().join("missing").exists());
}

#[cfg(unix)]
#[test]
fn trailing_separator_symlink_root_is_rejected_without_touching_its_target() {
    use std::os::unix::fs::symlink;

    let root = TestRoot::create("symlink-trailing");
    let target = root.path().join("target");
    std::fs::create_dir(&target).expect("target");
    let link = root.path().join("link");
    symlink(&target, &link).expect("symlink");
    let with_separator =
        std::path::PathBuf::from(format!("{}{}", link.display(), std::path::MAIN_SEPARATOR));
    assert_eq!(
        PasswordAuthority::initialize(&DeploymentRoot::for_test(with_separator)).unwrap_err(),
        IdentityError::InitializationRootUnsafe
    );
    assert!(
        !target.join("accounts.sqlite3").exists(),
        "no database in the target"
    );
    assert!(
        !target.join(".state").exists(),
        "no lock directory in the target"
    );
}

#[test]
fn raw_user_row_is_only_an_ordinary_fact() {
    let root = TestRoot::create("ordinary-fact");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);
    let connection = raw(root.path());
    let user = raw_user(&connection);
    // No conversion into a trusted principal exists. This test records the
    // runtime fact; the compile-fail control in the crate documentation
    // proves the type system rejects it.
    assert_eq!(user.status, "active");
    assert!(user.principal_id.starts_with("human:"));
}

#[tokio::test(flavor = "current_thread")]
async fn async_authentication_succeeds_and_fails_generically() {
    let root = TestRoot::create("async-auth");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    let user_id = bootstrap(&authority);

    let authenticated = authority
        .authenticate_async("ada@example.test", PASS)
        .await
        .expect("async authentication");
    assert_eq!(authenticated.user_id(), user_id);
    assert_eq!(
        authority
            .authenticate_async("ada@example.test", OTHER_PASS)
            .await
            .unwrap_err(),
        IdentityError::InvalidCredentials
    );
    // Unknown account runs the dummy verification branch.
    assert_eq!(
        authority
            .authenticate_async("unknown@example.test", PASS)
            .await
            .unwrap_err(),
        IdentityError::InvalidCredentials
    );
}

#[tokio::test(flavor = "current_thread")]
async fn timer_progresses_during_real_async_authentication() {
    let root = TestRoot::create("async-timer");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);

    let authentication = authority.authenticate_async("ada@example.test", PASS);
    tokio::pin!(authentication);
    let mut ticks = 0u32;
    let start = Instant::now();
    loop {
        tokio::select! {
            result = &mut authentication => {
                result.expect("authentication");
                break;
            }
            _ = tokio::time::sleep(Duration::from_millis(1)) => {
                ticks += 1;
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "authentication did not finish"
        );
    }
    assert!(
        ticks >= 3,
        "the runtime progressed only {ticks} times during authentication"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_real_authentications_stay_within_capacity() {
    let root = TestRoot::create("async-capacity");
    let user_id = {
        let deployment = DeploymentRoot::for_test(root.path());
        let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
        bootstrap(&authority)
    };
    let authority = Arc::new(
        PasswordAuthority::open_with(root.path(), PasswordPolicy::approved(), 2)
            .expect("open with two workers"),
    );

    let mut handles = Vec::new();
    for _ in 0..2 {
        let authority = Arc::clone(&authority);
        handles.push(tokio::spawn(async move {
            authority.authenticate_async("ada@example.test", PASS).await
        }));
    }
    let mut peak = 0usize;
    for _ in 0..200 {
        peak = peak.max(authority.test_outstanding());
        tokio::task::yield_now().await;
    }
    for handle in handles {
        let result = handle.await.expect("join").expect("authentication");
        assert_eq!(result.user_id(), user_id);
    }
    assert!(peak <= 2, "peak outstanding {peak} exceeded capacity");
}

#[tokio::test(flavor = "current_thread")]
async fn async_authentication_reports_controlled_overload() {
    let root = TestRoot::create("async-overload");
    {
        let deployment = DeploymentRoot::for_test(root.path());
        let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
        bootstrap(&authority);
    }
    let authority = PasswordAuthority::open_with(root.path(), PasswordPolicy::approved(), 1)
        .expect("open with one worker");

    let (release, released) = mpsc::channel::<()>();
    let released = Arc::new(Mutex::new(released));
    let blocker = {
        let released = Arc::clone(&released);
        authority
            .test_executor()
            .submit(move || {
                let _ = released.lock().expect("lock").recv();
            })
            .expect("blocker")
    };
    assert_eq!(authority.test_outstanding(), 1);
    assert_eq!(
        authority
            .authenticate_async("ada@example.test", PASS)
            .await
            .unwrap_err(),
        IdentityError::WorkerCapacityUnavailable
    );
    release.send(()).expect("release blocker");
    blocker.wait().expect("blocker finished");
    // The worker returns its permit before the result is delivered.
    assert_eq!(authority.test_outstanding(), 0);
    authority
        .authenticate_async("ada@example.test", PASS)
        .await
        .expect("authentication after capacity returns");
}

#[tokio::test(flavor = "current_thread")]
async fn cancelling_async_authentication_keeps_capacity_until_work_finishes() {
    let root = TestRoot::create("async-cancel");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);

    let mut authentication = Box::pin(authority.authenticate_async("ada@example.test", PASS));
    tokio::select! {
        result = &mut authentication => panic!("authentication finished before cancellation: {result:?}"),
        _ = tokio::time::sleep(Duration::from_millis(1)) => {}
    }
    assert_eq!(authority.test_outstanding(), 1);
    drop(authentication);
    assert_eq!(
        authority.test_outstanding(),
        1,
        "cancellation must not release capacity while work continues"
    );
    for _ in 0..400 {
        if authority.test_outstanding() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(authority.test_outstanding(), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn worker_panic_does_not_exhaust_async_capacity() {
    let root = TestRoot::create("async-panic");
    let deployment = DeploymentRoot::for_test(root.path());
    let authority = PasswordAuthority::initialize(&deployment).expect("initialize");
    bootstrap(&authority);

    let _panicking = authority
        .test_executor()
        .submit(|| -> u8 { panic!("worker panic") })
        .expect("submit");
    for _ in 0..200 {
        if authority.test_outstanding() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(authority.test_outstanding(), 0, "capacity recovered");
    authority
        .authenticate_async("ada@example.test", PASS)
        .await
        .expect("authentication after worker panic");
}
