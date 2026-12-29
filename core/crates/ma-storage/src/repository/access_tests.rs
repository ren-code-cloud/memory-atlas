//! Permanent isolated fixtures for the personal repository access service
//! (MA-IMP-05A-2C-1).
//!
//! Every test uses a real temporary deployment with a bootstrapped account, a
//! synthetic session and an isolated SQLite repository. No production database,
//! credential or memory repository is touched. Raw SQLite access stages only
//! states the production API deliberately cannot create.

use std::sync::Arc;
use std::time::{Duration, Instant};

use ma_identity::{DeploymentRoot, PasswordAuthority, SessionSecret};
use rusqlite::{params, Connection};

use super::access::{
    map_path_error, map_repository_error, PersonalRepositoryService, PersonalRepositoryStatus,
    RepositoryAccessError,
};
use super::identity::RepositoryIdentityRecord;
use super::paths::PathValidationError;
use super::personal::{Error as PersonalError, Request as PersonalRequest};
use super::tests::{
    accounts_database_path, database_path, locked_layout, opened_layout, tree_inventory,
    write_v2_database, BindingFixture,
};
use super::writer_lock::acquire_repository_writer_lock;
use super::RepositoryError;
use crate::ids::new_uuid7;
use crate::test_support::WorkerGate;

#[cfg(target_os = "linux")]
use super::tests::open_descriptors;

const CREATED: &str = "2026-12-18T12:00:00Z";

fn presented(fixture: &BindingFixture) -> SessionSecret {
    SessionSecret::from_presented(fixture.session_secret()).expect("presented session")
}

fn unknown_session() -> SessionSecret {
    SessionSecret::from_presented(&"0".repeat(64)).expect("synthetic session")
}

fn service(fixture: &mut BindingFixture) -> PersonalRepositoryService {
    let deployment = fixture.deployment().clone();
    let authority = Arc::new(fixture.take_authority());
    PersonalRepositoryService::new(deployment, authority).expect("matching service")
}

fn gated_service(
    fixture: &mut BindingFixture,
    gate: &Arc<WorkerGate>,
) -> PersonalRepositoryService {
    service(fixture).with_worker_gate(gate.clone())
}

/// Bounded wait for admission capacity to return after workers actually end.
async fn await_permits(service: &PersonalRepositoryService, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while service.available_permits() != expected && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        service.available_permits(),
        expected,
        "admission capacity was not restored"
    );
}

/// Upper bound for one spawned task to settle.
const JOIN_LIMIT: Duration = Duration::from_secs(60);

/// Bounded join: a stuck task fails the test instead of hanging it.
async fn join<T>(handle: tokio::task::JoinHandle<T>) -> T {
    tokio::time::timeout(JOIN_LIMIT, handle)
        .await
        .expect("the task did not finish before its deadline")
        .expect("the task did not panic")
}

#[test]
fn ins01_matching_authority_and_deployment_construct_the_service() {
    let mut fixture = BindingFixture::create("ins-01");
    let deployment = fixture.deployment().clone();
    let authority = Arc::new(fixture.take_authority());
    let service = PersonalRepositoryService::new(deployment, authority).expect("constructs");
    assert_eq!(service.available_permits(), 64);
}

#[test]
fn ins02_a_different_deployment_root_is_rejected() {
    let mut first = BindingFixture::create("ins-02-a");
    let second = BindingFixture::create("ins-02-b");
    let other_deployment = second.deployment().clone();
    let authority = Arc::new(first.take_authority());
    let error = match PersonalRepositoryService::new(other_deployment, authority) {
        Ok(_) => panic!("a different root must be rejected"),
        Err(error) => error,
    };
    assert_eq!(error, RepositoryAccessError::ConfigurationMismatch);
}

#[test]
fn ins03_a_different_configured_audience_is_rejected() {
    let mut fixture = BindingFixture::create("ins-03");
    let root = fixture.deployment_root().to_path_buf();
    let authority = Arc::new(fixture.take_authority());
    let deployment = DeploymentRoot::for_test_with_audience(root, "another-service");
    let error = match PersonalRepositoryService::new(deployment, authority) {
        Ok(_) => panic!("a different audience must be rejected"),
        Err(error) => error,
    };
    assert_eq!(error, RepositoryAccessError::ConfigurationMismatch);
}

#[tokio::test]
async fn ins04_active_repository_returns_ready() {
    let mut fixture = BindingFixture::create("ins-04");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let status = service
        .inspect_personal_repository(&session)
        .await
        .expect("inspection");
    assert_eq!(status, PersonalRepositoryStatus::Ready);
}

#[tokio::test]
async fn ins05_unknown_session_is_rejected_before_repository_access() {
    let mut fixture = BindingFixture::create("ins-05");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let before = tree_inventory(&root);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&unknown_session())
        .await
        .expect_err("unknown session");
    assert_eq!(error, RepositoryAccessError::AuthenticationRequired);
    assert_eq!(tree_inventory(&root), before, "no repository access");
}

#[tokio::test]
async fn ins06_expired_session_is_rejected() {
    let mut fixture = BindingFixture::create("ins-06");
    fixture.with_connection(|connection| {
        connection
            .execute(
                "UPDATE user_sessions \
                 SET expires_at = created_at, idle_expires_at = created_at, last_used_at = created_at",
                [],
            )
            .expect("expire session");
    });
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("expired session");
    assert_eq!(error, RepositoryAccessError::AuthenticationRequired);
}

#[tokio::test]
async fn ins07_revoked_session_is_rejected() {
    let mut fixture = BindingFixture::create("ins-07");
    fixture
        .authority()
        .logout(fixture.session_secret())
        .expect("logout");
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("revoked session");
    assert_eq!(error, RepositoryAccessError::AuthenticationRequired);
}

#[tokio::test]
async fn ins08_disabled_account_is_rejected() {
    let mut fixture = BindingFixture::create("ins-08");
    fixture.with_connection(|connection| {
        connection
            .execute("UPDATE users SET status = 'disabled'", [])
            .expect("disable account");
    });
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("disabled account");
    assert_eq!(error, RepositoryAccessError::AuthenticationRequired);
}

#[tokio::test]
async fn ins09_missing_registry_entry_is_not_provisioned() {
    let mut fixture = BindingFixture::create("ins-09");
    let owner = fixture.user_id().to_owned();
    fixture.with_connection(|connection| {
        connection
            .execute(
                "DELETE FROM repositories WHERE owner_id = ?1",
                params![owner],
            )
            .expect("remove registry row");
    });
    let session = presented(&fixture);
    let service = service(&mut fixture);
    assert_eq!(
        service
            .inspect_personal_repository(&session)
            .await
            .expect("resolution"),
        PersonalRepositoryStatus::NotProvisioned
    );
}

#[tokio::test]
async fn ins10_provisioning_entry_is_provisioning() {
    let mut fixture = BindingFixture::create("ins-10");
    fixture.with_connection(|connection| {
        connection
            .execute(
                "UPDATE repositories SET provisioning_state = 'provisioning', activated_at = NULL",
                [],
            )
            .expect("provisioning row");
    });
    let session = presented(&fixture);
    let service = service(&mut fixture);
    assert_eq!(
        service
            .inspect_personal_repository(&session)
            .await
            .expect("resolution"),
        PersonalRepositoryStatus::Provisioning
    );
}

#[tokio::test]
async fn ins11_failed_entry_is_provisioning_failed() {
    let mut fixture = BindingFixture::create("ins-11");
    fixture.with_connection(|connection| {
        connection
            .execute(
                "UPDATE repositories SET provisioning_state = 'failed', activated_at = NULL",
                [],
            )
            .expect("failed row");
    });
    let session = presented(&fixture);
    let service = service(&mut fixture);
    assert_eq!(
        service
            .inspect_personal_repository(&session)
            .await
            .expect("resolution"),
        PersonalRepositoryStatus::ProvisioningFailed
    );
}

#[tokio::test]
async fn ins12_invalid_registry_data_fails_closed() {
    let mut fixture = BindingFixture::create("ins-12");
    fixture.with_connection(|connection| {
        connection
            .execute_batch("PRAGMA ignore_check_constraints = ON;")
            .expect("relax constraints");
        connection
            .execute("UPDATE repositories SET created_at = 'not-a-date'", [])
            .expect("corrupt registry");
    });
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("invalid registry");
    assert_eq!(error, RepositoryAccessError::VerificationFailed);
}

#[tokio::test]
async fn ins13_unsupported_active_context_fails_closed() {
    let mut fixture = BindingFixture::create("ins-13");
    let owner = fixture.user_id().to_owned();
    fixture.with_connection(|connection| {
        connection
            .execute(
                "INSERT INTO organizations(org_id, name, slug, status, visibility_policy, \
                 created_by_user_id, created_at, updated_at) \
                 VALUES ('org-1', 'Org One', 'org-one', 'active', 'member_all', ?1, ?2, ?2)",
                params![owner, CREATED],
            )
            .expect("insert organization");
        connection
            .execute("UPDATE user_sessions SET active_org_id = 'org-1'", [])
            .expect("attach organization context");
    });
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("unsupported context");
    assert_eq!(error, RepositoryAccessError::AccessDenied);
}

#[tokio::test]
async fn ins14_missing_physical_repository_creates_nothing() {
    let mut fixture = BindingFixture::create("ins-14");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    std::fs::remove_file(database_path(&root)).expect("remove database");
    let before = tree_inventory(&root);
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("missing repository");
    assert_eq!(error, RepositoryAccessError::RepositoryUnavailable);
    assert_eq!(tree_inventory(&root), before);
    assert!(!database_path(&root).exists(), "nothing was created");
}

#[tokio::test]
async fn ins15_mismatched_repository_owner_prevents_access() {
    let mut fixture = BindingFixture::create("ins-15");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let other_owner = RepositoryIdentityRecord::new(
        binding.repository_id(),
        &new_uuid7(),
        "another-owner",
        CREATED,
    )
    .expect("other identity");
    write_v2_database(&database_path(&root), &other_owner);
    let before = tree_inventory(&root);
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("owner mismatch");
    assert_eq!(error, RepositoryAccessError::VerificationFailed);
    assert_eq!(tree_inventory(&root), before);
}

#[tokio::test]
async fn ins16_unsupported_or_malformed_schema_is_rejected_and_preserved() {
    let mut fixture = BindingFixture::create("ins-16");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let database = database_path(&root);
    {
        let connection = Connection::open(&database).expect("raw connection");
        connection
            .execute_batch("DROP INDEX ix_repository_audit_request;")
            .expect("tamper schema");
    }
    let bytes = std::fs::read(&database).expect("database bytes");
    let before = tree_inventory(&root);
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("tampered schema");
    assert_eq!(error, RepositoryAccessError::VerificationFailed);
    assert_eq!(std::fs::read(&database).expect("bytes"), bytes);
    assert_eq!(tree_inventory(&root), before);
}

#[tokio::test]
async fn ins17_managed_inspection_retains_the_lock_until_service_drop() {
    let mut fixture = BindingFixture::create("ins-17");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let service = service(&mut fixture);
    assert_eq!(
        service
            .inspect_personal_repository(&session)
            .await
            .expect("inspection"),
        PersonalRepositoryStatus::Ready
    );
    assert!(acquire_repository_writer_lock(&binding, fixture.deployment()).is_err());
    drop(service);
    let relocked = acquire_repository_writer_lock(&binding, fixture.deployment())
        .expect("the writer lock was released");
    drop(relocked);
    assert!(
        database_path(&root).is_file(),
        "the repository database still exists"
    );
    #[cfg(target_os = "linux")]
    assert_eq!(
        open_descriptors(&database_path(&root)),
        0,
        "the connection was closed"
    );
}

#[tokio::test]
async fn ins18_external_writer_contention_returns_repository_busy() {
    let mut fixture = BindingFixture::create("ins-18");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let held = acquire_repository_writer_lock(&binding, fixture.deployment()).expect("hold");
    let error = service
        .inspect_personal_repository(&session)
        .await
        .expect_err("contended");
    assert_eq!(error, RepositoryAccessError::RepositoryBusy);
    drop(held);
    assert_eq!(
        service
            .inspect_personal_repository(&session)
            .await
            .expect("after release"),
        PersonalRepositoryStatus::Ready
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ins19_eight_admitted_inspections_share_one_worker() {
    let mut fixture = BindingFixture::create("ins-19");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::before_open();
    let service = Arc::new(gated_service(&mut fixture, &gate));
    let release = gate.release_guard();

    let mut tasks = Vec::new();
    // Stage each admission independently so the identity executor's
    // separate ingress bound cannot mask the repository queue limit.
    for i in 1..=8 {
        let caller = service.clone();
        let session = session.clone();
        tasks.push(tokio::spawn(async move {
            caller.inspect_personal_repository(&session).await
        }));
        await_permits(&service, 64 - i).await;
    }
    tokio::task::block_in_place(|| gate.wait_entered(1));
    await_permits(&service, 56).await;
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Err(RepositoryAccessError::CapacityExceeded)
    );
    release.release();
    for task in tasks {
        assert_eq!(join(task).await, Ok(PersonalRepositoryStatus::Ready));
    }
    assert_eq!(gate.commands_processed(), 8);
    assert_eq!(service.available_permits(), 64);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ins20_cancellation_retains_capacity_until_the_worker_ends() {
    let mut fixture = BindingFixture::create("ins-20");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::before_open();
    let service = Arc::new(gated_service(&mut fixture, &gate));
    let release = gate.release_guard();

    let first = tokio::spawn({
        let service = service.clone();
        let session = session.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    first.abort();
    let cancelled = tokio::time::timeout(JOIN_LIMIT, first)
        .await
        .expect("the aborted task did not settle before its deadline")
        .expect_err("the aborted task must report cancellation");
    assert!(
        cancelled.is_cancelled(),
        "the task must be cancelled, not panicked: {cancelled:?}"
    );
    assert_eq!(
        service.available_permits(),
        63,
        "dispatched work retains its slot"
    );
    release.release();
    await_permits(&service, 64).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ins21_worker_panic_releases_capacity_and_resources() {
    // Pre-open panic: the permit is dropped by unwind before any repository
    // resource exists.
    let mut fixture = BindingFixture::create("ins-21");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::before_open();
    let service = Arc::new(gated_service(&mut fixture, &gate));
    let release = gate.release_guard();

    let task = tokio::spawn({
        let service = service.clone();
        let session = session.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    release.release_with_panic();

    let error = join(task)
        .await
        .expect_err("a panicked worker is not a result");
    assert_eq!(error, RepositoryAccessError::ExecutionUnavailable);
    await_permits(&service, 64).await;
    let relocked = acquire_repository_writer_lock(&binding, fixture.deployment())
        .expect("the writer lock was released");
    drop(relocked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ins21b_after_open_panic_releases_resources() {
    let mut fixture = BindingFixture::create("ins-21b");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::after_open();
    let service = Arc::new(gated_service(&mut fixture, &gate));
    let release = gate.release_guard();

    let task = tokio::spawn({
        let service = service.clone();
        let session = session.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));

    // The worker opened the repository successfully and is paused while
    // `OpenedRepository` is alive: the writer lock is held and, on Linux, the
    // database descriptor is open.
    assert!(matches!(
        acquire_repository_writer_lock(&binding, fixture.deployment()),
        Err(RepositoryError::WriterBusy)
    ));
    #[cfg(target_os = "linux")]
    assert!(
        open_descriptors(&database_path(&root)) >= 1,
        "the opened connection is live"
    );

    release.release_with_panic();
    let error = join(task)
        .await
        .expect_err("a panicked worker is not a result");
    assert_eq!(error, RepositoryAccessError::ExecutionUnavailable);
    await_permits(&service, 64).await;
    #[cfg(target_os = "linux")]
    assert_eq!(
        open_descriptors(&database_path(&root)),
        0,
        "the connection was closed by unwind"
    );
    let relocked = acquire_repository_writer_lock(&binding, fixture.deployment())
        .expect("the writer lock was released");
    drop(relocked);

    // The same service still works afterwards.
    assert_eq!(
        service
            .inspect_personal_repository(&session)
            .await
            .expect("subsequent inspection"),
        PersonalRepositoryStatus::Ready
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ins22_revocation_during_inspection_prevents_ready() {
    let mut fixture = BindingFixture::create("ins-22");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let secret = fixture.session_secret().to_owned();
    let deployment = fixture.deployment().clone();
    let authority = Arc::new(fixture.take_authority());
    let gate = WorkerGate::before_open();
    let service = Arc::new(
        PersonalRepositoryService::new(deployment, authority.clone())
            .expect("service")
            .with_worker_gate(gate.clone()),
    );
    let release = gate.release_guard();

    let task = tokio::spawn({
        let service = service.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    authority.logout(&secret).expect("revoke during inspection");
    release.release();

    let error = join(task)
        .await
        .expect_err("a revoked session must not reach Ready");
    assert_eq!(error, RepositoryAccessError::AuthenticationRequired);
    await_permits(&service, 64).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ins22b_binding_change_during_inspection_prevents_ready() {
    let mut fixture = BindingFixture::create("ins-22b");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let owner = fixture.user_id().to_owned();
    let accounts = accounts_database_path(fixture.deployment_root());
    let deployment = fixture.deployment().clone();
    let authority = Arc::new(fixture.take_authority());
    let gate = WorkerGate::before_open();
    let service = Arc::new(
        PersonalRepositoryService::new(deployment, authority)
            .expect("service")
            .with_worker_gate(gate.clone()),
    );
    let release = gate.release_guard();

    let task = tokio::spawn({
        let service = service.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));

    // The session stays valid; only the active repository binding changes.
    // The replacement row is read back by the genuine resolver at the final
    // authorization, so both bindings are authority-generated.
    let new_repository = new_uuid7();
    let root_ref = format!("repositories/{new_repository}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");
    {
        let connection = Connection::open(&accounts).expect("raw accounts connection");
        connection
            .busy_timeout(Duration::from_secs(5))
            .expect("busy timeout");
        connection
            .execute(
                "UPDATE repositories SET repository_id = ?1, root_ref = ?2, database_ref = ?3 \
                 WHERE owner_id = ?4",
                params![new_repository, root_ref, database_ref, owner],
            )
            .expect("change the active binding");
        let changed: i64 = connection
            .query_row(
                "SELECT count(*) FROM repositories WHERE repository_id = ?1 AND owner_id = ?2",
                params![new_repository, owner],
                |row| row.get(0),
            )
            .expect("count changed registry rows");
        assert_eq!(changed, 1, "the registry names a different repository");
    }

    release.release();
    let error = join(task)
        .await
        .expect_err("a changed binding must not reach Ready");
    assert_eq!(error, RepositoryAccessError::AccessDenied);
    await_permits(&service, 64).await;
    drop(service);
    let relocked = acquire_repository_writer_lock(&binding, fixture.deployment())
        .expect("the writer lock was released");
    drop(relocked);
}

#[tokio::test]
async fn ins23_diagnostics_do_not_leak_canaries() {
    let mut fixture = BindingFixture::create("ins-23");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let root_text = root.display().to_string();
    let deployment_text = fixture.deployment_root().display().to_string();
    let owner = fixture.user_id().to_owned();
    let canary = "deadbeef".repeat(8);
    let canary_session = SessionSecret::from_presented(&canary).expect("canary session");
    let service = service(&mut fixture);

    let error = service
        .inspect_personal_repository(&canary_session)
        .await
        .expect_err("unknown session");
    for text in [format!("{error}"), format!("{error:?}")] {
        assert!(!text.contains(&canary), "the session canary leaked");
        assert!(!text.contains(&root_text), "the repository path leaked");
        assert!(
            !text.contains(&deployment_text),
            "the deployment path leaked"
        );
        assert!(!text.contains(&owner), "the owner identifier leaked");
        assert!(
            !text.to_ascii_lowercase().contains("sqlite"),
            "driver detail leaked"
        );
    }

    // A storage failure stays equally opaque.
    std::fs::remove_file(database_path(&root)).expect("remove database");
    let storage_error = service
        .inspect_personal_repository(&presented(&fixture))
        .await
        .expect_err("missing repository");
    assert_eq!(storage_error, RepositoryAccessError::RepositoryUnavailable);
    for text in [format!("{storage_error}"), format!("{storage_error:?}")] {
        assert!(!text.contains(&root_text));
        assert!(!text.to_ascii_lowercase().contains("sqlite"));
    }

    // Every status is payload-free.
    for status in [
        PersonalRepositoryStatus::NotProvisioned,
        PersonalRepositoryStatus::Provisioning,
        PersonalRepositoryStatus::Ready,
        PersonalRepositoryStatus::ProvisioningFailed,
    ] {
        let debug = format!("{status:?}");
        assert!(!debug.contains('('), "a status carries no payload");
        assert!(!debug.contains(&owner));
    }
}

#[tokio::test]
async fn ins25_inspection_preserves_inventory_and_expected_account_activity() {
    let mut fixture = BindingFixture::create("ins-25");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let read_session = |fixture: &mut BindingFixture| {
        fixture.with_connection(|connection| {
            connection
                .query_row(
                    "SELECT last_used_at, idle_expires_at FROM user_sessions",
                    [],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .expect("session row")
        })
    };
    let before = read_session(&mut fixture);
    let inventory = tree_inventory(&root);
    let service = service(&mut fixture);
    assert_eq!(
        service
            .inspect_personal_repository(&session)
            .await
            .expect("inspection"),
        PersonalRepositoryStatus::Ready
    );
    drop(service);
    let after = read_session(&mut fixture);
    assert!(after.0 >= before.0, "last_used_at never regresses");
    assert!(after.1 >= before.1, "idle_expires_at never regresses");
    assert_eq!(tree_inventory(&root), inventory, "repository unchanged");
}

#[test]
fn c1_err_01_to_06_are_recorded_individually() {
    // C1-ERR-01
    assert_eq!(
        map_repository_error(RepositoryError::ExistingDatabase),
        RepositoryAccessError::VerificationFailed
    );
    // C1-ERR-02
    assert_eq!(
        map_repository_error(RepositoryError::LockUnavailable),
        RepositoryAccessError::RepositoryUnavailable
    );
    // C1-ERR-03
    assert_eq!(
        map_repository_error(RepositoryError::TruncatedDatabase),
        RepositoryAccessError::VerificationFailed
    );
    // C1-ERR-04
    assert_eq!(
        map_repository_error(RepositoryError::SafeguardUnavailable),
        RepositoryAccessError::RepositoryUnavailable
    );
    // C1-ERR-05: the driver payload is discarded, never rendered.
    const CANARY: &str = "CANARY-driver-text-must-not-escape";
    let raw = RepositoryError::Sqlite(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(1),
        Some(CANARY.to_owned()),
    ));
    assert!(
        format!("{raw}").contains(CANARY),
        "the control error carries the canary"
    );
    let sanitized = map_repository_error(raw);
    assert_eq!(sanitized, RepositoryAccessError::RepositoryUnavailable);
    assert!(!format!("{sanitized}").contains(CANARY));
    assert!(!format!("{sanitized:?}").contains(CANARY));
    // C1-ERR-06
    assert_eq!(
        map_path_error(PathValidationError::InvalidDeploymentRoot),
        RepositoryAccessError::ConfigurationMismatch
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_revoked_waiter_skips_sqlite_and_preserves_other_session() {
    let mut fixture = BindingFixture::create("managed-revoke");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let authority = Arc::new(fixture.take_authority());
    let second = authority
        .login(
            "ada@example.test",
            "correct horse battery staple",
            None,
            super::tests::AUDIENCE,
        )
        .expect("second login");
    let other = SessionSecret::from_presented(second.secret().expose_secret()).unwrap();
    let gate = WorkerGate::after_revalidate();
    let service = Arc::new(
        PersonalRepositoryService::new(fixture.deployment().clone(), authority.clone())
            .unwrap()
            .with_worker_gate(gate.clone()),
    );
    let release = gate.release_guard();
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    let first = tokio::spawn({
        let service = service.clone();
        let session = session.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let queued = tokio::spawn({
        let service = service.clone();
        async move { service.inspect_personal_repository(&other).await }
    });
    await_permits(&service, 62).await;
    authority.logout(second.secret().expose_secret()).unwrap();
    release.release();
    assert_eq!(join(first).await, Ok(PersonalRepositoryStatus::Ready));
    assert_eq!(
        join(queued).await,
        Err(RepositoryAccessError::AuthenticationRequired)
    );
    await_permits(&service, 64).await;
    assert!(acquire_repository_writer_lock(&binding, fixture.deployment()).is_err());
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
}

#[tokio::test]
async fn managed_reuse_rejects_changed_schema_and_workspace() {
    for schema in [true, false] {
        let mut fixture = BindingFixture::create("managed-drift");
        let binding = fixture.binding();
        let (root, _) = opened_layout(&fixture, &binding);
        let session = presented(&fixture);
        let service = service(&mut fixture);
        assert_eq!(
            service.inspect_personal_repository(&session).await,
            Ok(PersonalRepositoryStatus::Ready)
        );
        {
            let db = Connection::open(database_path(&root)).unwrap();
            if schema {
                db.execute_batch("PRAGMA user_version=99").unwrap();
            } else {
                let trigger: String = db
                    .query_row(
                        "SELECT sql FROM sqlite_schema WHERE name='repository_identity_no_update'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                db.execute_batch("DROP TRIGGER repository_identity_no_update")
                    .unwrap();
                db.execute(
                    "UPDATE repository_identity SET workspace_id=?1",
                    [new_uuid7()],
                )
                .unwrap();
                db.execute_batch(&trigger).unwrap();
            }
        }
        assert_eq!(
            service.inspect_personal_repository(&session).await,
            Err(RepositoryAccessError::VerificationFailed)
        );
        tokio::time::timeout(JOIN_LIMIT, async {
            while acquire_repository_writer_lock(&binding, fixture.deployment()).is_err() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("invalid generation retired");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_queue_cancellation_releases_only_queued_capacity() {
    let mut fixture = BindingFixture::create("managed-cancel");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::before_open();
    let service = Arc::new(gated_service(&mut fixture, &gate));
    let release = gate.release_guard();
    let start = || {
        let service = service.clone();
        let session = session.clone();
        tokio::spawn(async move { service.inspect_personal_repository(&session).await })
    };
    let first = start();
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let queued = start();
    await_permits(&service, 62).await;
    queued.abort();
    assert!(queued.await.unwrap_err().is_cancelled());
    await_permits(&service, 63).await;
    release.release();
    assert_eq!(join(first).await, Ok(PersonalRepositoryStatus::Ready));
    assert_eq!(gate.commands_processed(), 1);
    await_permits(&service, 64).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_expired_turn_cannot_execute_after_worker_resumes() {
    let mut fixture = BindingFixture::create("managed-expired");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::before_command();
    let service = gated_service(&mut fixture, &gate);
    let release = gate.release_guard();
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let service = service.with_timeout(Duration::from_millis(200));
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Err(RepositoryAccessError::RepositoryBusy)
    );
    assert_eq!(gate.commands_processed(), 1);
    release.release();
    await_permits(&service, 64).await;
    let service = service.with_timeout(Duration::from_secs(5));
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    assert!(acquire_repository_writer_lock(&binding, fixture.deployment()).is_err());
}

#[tokio::test]
async fn metrics_are_fixed_aggregate_gauges_without_identity_or_path_labels() {
    let mut fixture = BindingFixture::create("metrics-redaction");
    let binding = fixture.binding();
    let (root, _) = opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let service = service(&mut fixture);
    let before: crate::RepositoryRuntimeSnapshot = service.metrics().await.unwrap();
    assert_eq!(
        (
            before.opening,
            before.ready,
            before.draining,
            before.active_workers
        ),
        (0, 0, 0, 0)
    );
    assert_eq!(
        (
            before.available_repository_slots,
            before.available_opening_slots
        ),
        (8, 2)
    );
    assert_eq!(
        (
            before.admitted_waiters,
            before.admitted_inspections,
            before.closing
        ),
        (0, 0, false)
    );
    assert_eq!(
        service
            .inspect_personal_repository(&unknown_session())
            .await,
        Err(RepositoryAccessError::AuthenticationRequired)
    );
    // Gauges are unchanged by a rejected resolve; aggregate diagnostics
    // legitimately count it (MA-RUNTIME-R1).
    let after_unknown = service.metrics().await.unwrap();
    assert_eq!(
        (
            after_unknown.opening,
            after_unknown.ready,
            after_unknown.draining,
            after_unknown.active_workers,
            after_unknown.admitted_waiters,
            after_unknown.admitted_inspections,
            after_unknown.available_repository_slots,
            after_unknown.available_opening_slots,
            after_unknown.closing,
        ),
        (
            before.opening,
            before.ready,
            before.draining,
            before.active_workers,
            before.admitted_waiters,
            before.admitted_inspections,
            before.available_repository_slots,
            before.available_opening_slots,
            before.closing,
        )
    );
    assert_eq!(
        after_unknown.diagnostics.outcomes_authentication_required,
        before.diagnostics.outcomes_authentication_required + 1
    );
    assert_eq!(
        after_unknown.diagnostics.resolve.count,
        before.diagnostics.resolve.count + 1
    );
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    let ready = service.metrics().await.unwrap();
    assert_eq!(
        (
            ready.ready,
            ready.active_workers,
            ready.available_repository_slots
        ),
        (1, 1, 7)
    );
    assert_eq!(ready.admitted_inspections, 0);
    let root_text = root.display().to_string();
    let deployment = fixture.deployment_root().display().to_string();
    for text in [format!("{ready:?}"), format!("{ready:#?}")] {
        for canary in [
            session.expose_secret(),
            binding.repository_id(),
            binding.owner_user_id(),
            binding.owner_principal_id(),
            binding.root_ref(),
            binding.database_ref(),
            &root_text,
            &deployment,
        ] {
            assert!(!text.contains(canary), "sensitive metric output");
        }
    }
    assert!(service.shutdown().await);
    assert_eq!(
        service.metrics().await,
        Err(RepositoryAccessError::ExecutionUnavailable)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn metrics_distinguish_fifo_waits_from_worker_activity_while_closing() {
    let mut fixture = BindingFixture::create("metrics-queue");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::after_open();
    let release = gate.release_guard();
    let service = Arc::new(gated_service(&mut fixture, &gate));
    let start = || {
        let service = service.clone();
        let session = session.clone();
        tokio::spawn(async move { service.inspect_personal_repository(&session).await })
    };
    let active = start();
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let queued = start();
    tokio::time::timeout(JOIN_LIMIT, async {
        loop {
            let sample = service.metrics().await.unwrap();
            if sample.admitted_inspections == 2 {
                assert_eq!((sample.opening, sample.ready, sample.draining), (1, 0, 0));
                assert_eq!((sample.active_workers, sample.admitted_waiters), (1, 1));
                assert_eq!(
                    (
                        sample.available_repository_slots,
                        sample.available_opening_slots
                    ),
                    (7, 1)
                );
                assert!(!sample.closing);
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("both inspections admitted");
    queued.abort();
    assert!(queued.await.unwrap_err().is_cancelled());
    active.abort();
    assert!(active.await.unwrap_err().is_cancelled());
    let stop = service.shutdown();
    tokio::pin!(stop);
    tokio::select! {
        biased;
        _=&mut stop=>panic!("shutdown completed with a gated worker"),
        result=service.metrics()=>{
            let sample=result.unwrap();
            assert!(sample.closing);
            assert_eq!(sample.admitted_inspections,1);
            assert_eq!(sample.admitted_waiters,0);
            assert_eq!(sample.active_workers,1);
        }
    }
    release.release();
    assert!(stop.await);
    assert_eq!(
        service.metrics().await,
        Err(RepositoryAccessError::ExecutionUnavailable)
    );
}

fn empty_registry(tag: &str) -> BindingFixture {
    let mut fixture = BindingFixture::create(tag);
    fixture.with_connection(|db| {
        assert_eq!(db.execute("DELETE FROM repositories", []).unwrap(), 1);
    });
    fixture
}

fn setup_accounts(f: &BindingFixture) -> Connection {
    Connection::open(accounts_database_path(f.deployment_root())).unwrap()
}

fn setup_totals(f: &BindingFixture) -> (i64, i64, i64) {
    setup_accounts(f)
        .query_row(
            "SELECT (SELECT count(*) FROM repositories),
        (SELECT count(*) FROM accounts_audit_events WHERE event_type='repository.provisioning'),
        (SELECT count(*) FROM accounts_audit_events WHERE event_type='repository.activated')",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_self_service_concurrent_retry_creates_one_verified_repository() {
    use PersonalRepositoryStatus::*;
    let mut f = empty_registry("setup-success");
    let session = presented(&f);
    let svc = service(&mut f);
    assert_eq!(
        svc.inspect_personal_repository(&session).await,
        Ok(NotProvisioned)
    );
    let (a, b) = tokio::join!(
        svc.provision_personal_repository(&session),
        svc.provision_personal_repository(&session)
    );
    assert!(a == Ok(Ready) || b == Ok(Ready), "{a:?} {b:?}");
    for result in [a, b] {
        assert!(matches!(
            result,
            Ok(Ready | Provisioning) | Err(RepositoryAccessError::RepositoryBusy)
        ));
    }
    assert_eq!(setup_totals(&f), (1, 1, 1));
    let (owner,root,db):(String,String,String)=setup_accounts(&f).query_row("SELECT owner_id,root_ref,database_ref FROM repositories WHERE provisioning_state='active' AND activated_at IS NOT NULL",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
    assert_eq!(owner, f.user_id());
    assert_eq!(db, format!("{root}/.state/repository.sqlite3"));
    let root = f.deployment_root().join(root);
    let before = tree_inventory(&root);
    assert_eq!(svc.provision_personal_repository(&session).await, Ok(Ready));
    assert_eq!(setup_totals(&f), (1, 1, 1));
    assert!(svc.shutdown().await);
    assert_eq!(tree_inventory(&root), before);
    let conn = Connection::open_with_flags(
        database_path(&root),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        conn.query_row(
            "SELECT count(*) FROM audit_events WHERE event_type='repository.created'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn setup_rejects_unknown_session_and_preserves_missing_state() {
    let mut f = empty_registry("setup-invalid");
    let svc = service(&mut f);
    assert_eq!(
        svc.provision_personal_repository(&unknown_session()).await,
        Err(RepositoryAccessError::AuthenticationRequired)
    );
    assert_eq!(setup_totals(&f), (0, 0, 0));
    assert!(!f.deployment_root().join("repositories").exists());
}

#[tokio::test]
async fn setup_audit_failure_rolls_back_each_accounts_transition() {
    for activation in [false, true] {
        let mut f = empty_registry("setup-rollback");
        let session = presented(&f);
        let svc = service(&mut f);
        let event = if activation {
            "repository.activated"
        } else {
            "repository.provisioning"
        };
        setup_accounts(&f).execute_batch(&format!("CREATE TRIGGER fail_setup BEFORE INSERT ON accounts_audit_events WHEN NEW.event_type='{event}' BEGIN SELECT RAISE(ABORT,'injected'); END;")).unwrap();
        assert_eq!(
            svc.provision_personal_repository(&session).await,
            Err(RepositoryAccessError::AuthorityUnavailable)
        );
        if activation {
            assert_eq!(setup_totals(&f), (1, 1, 0));
            let root = f.deployment_root().join("repositories");
            let before = tree_inventory(&root);
            setup_accounts(&f)
                .execute_batch("DROP TRIGGER fail_setup")
                .unwrap();
            assert_eq!(
                svc.provision_personal_repository(&session).await,
                Ok(PersonalRepositoryStatus::Provisioning)
            );
            assert_eq!(tree_inventory(&root), before);
            assert_eq!(setup_totals(&f), (1, 1, 0));
        } else {
            assert_eq!(setup_totals(&f), (0, 0, 0));
            assert!(!f.deployment_root().join("repositories").exists());
        }
    }
}

#[tokio::test]
async fn setup_rejects_existing_tree_without_touching_files() {
    let f = empty_registry("setup-collision");
    let session = presented(&f);
    let grant = f
        .authority()
        .reserve_personal_repository(&session, ())
        .await
        .unwrap()
        .unwrap();
    let root = f.deployment_root().join(grant.root_ref());
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("unrelated"), b"unchanged").unwrap();
    let before = tree_inventory(&root);
    assert!(super::provisioning::prepare(&grant, f.deployment()).is_err());
    assert_eq!(tree_inventory(&root), before);
    assert_eq!(setup_totals(&f), (1, 1, 0));
}

#[tokio::test]
async fn setup_rechecks_revocation_before_activation() {
    let f = empty_registry("setup-revoke");
    let session = presented(&f);
    let grant = f
        .authority()
        .reserve_personal_repository(&session, ())
        .await
        .unwrap()
        .unwrap();
    let (lock, evidence) = super::provisioning::prepare(&grant, f.deployment()).unwrap();
    f.authority().logout(session.expose_secret()).unwrap();
    assert!(f
        .authority()
        .activate_personal_repository(&session, grant, evidence, lock)
        .await
        .is_err());
    assert_eq!(setup_totals(&f), (1, 1, 0));
}

#[tokio::test]
async fn setup_activation_rejects_evidence_from_another_deployment() {
    let a = empty_registry("setup-owner-a");
    let b = empty_registry("setup-owner-b");
    let session = presented(&a);
    let grant = a
        .authority()
        .reserve_personal_repository(&session, ())
        .await
        .unwrap()
        .unwrap();
    let other = b
        .authority()
        .reserve_personal_repository(&presented(&b), ())
        .await
        .unwrap()
        .unwrap();
    let (_lock, proof) = super::provisioning::prepare(&other, b.deployment()).unwrap();
    assert!(a
        .authority()
        .activate_personal_repository(&session, grant, proof, _lock)
        .await
        .is_err());
    assert_eq!(setup_totals(&a), (1, 1, 0));
    assert_eq!(setup_totals(&b), (1, 1, 0));
}

#[cfg(unix)]
#[tokio::test]
async fn setup_rejects_redirected_repository_parent_and_never_retries() {
    let mut f = empty_registry("setup-link");
    let destination = f.deployment_root().join("sibling");
    std::fs::create_dir(&destination).unwrap();
    std::os::unix::fs::symlink(&destination, f.deployment_root().join("repositories")).unwrap();
    let session = presented(&f);
    let svc = service(&mut f);
    assert_eq!(
        svc.provision_personal_repository(&session).await,
        Err(RepositoryAccessError::VerificationFailed)
    );
    assert_eq!(
        svc.provision_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Provisioning)
    );
    assert_eq!(setup_totals(&f), (1, 1, 0));
    assert_eq!(std::fs::read_dir(destination).unwrap().count(), 0);
}

mod approvals {
    use super::*;
    use ma_identity::{approval_store::*, RecoveryTransition::*};
    fn candidate() -> Candidate {
        Candidate::new(
            "suggestion",
            1,
            "memory",
            b"private fixture bytes".to_vec(),
            Choice::Approve,
        )
        .unwrap()
    }
    fn decide(p: &Prompt) -> Command {
        Command::Decide {
            prompt: p.clone(),
            request: "request".into(),
        }
    }
    fn recover(r: &Receipt) -> Command {
        Command::Recover {
            operation: r.operation.clone(),
            transition: CompleteCommittedPublication,
        }
    }
    async fn show(s: &PersonalRepositoryService, k: &SessionSecret, c: Candidate) -> Prompt {
        let Outcome::Presented(p) = s.approval(k, Command::Present(c.clone())).await.unwrap()
        else {
            panic!()
        };
        assert!(p.candidate == c);
        p
    }
    async fn commit(s: &PersonalRepositoryService, k: &SessionSecret, p: &Prompt) -> Receipt {
        let Outcome::Committed(r) = s.approval(k, decide(p)).await.unwrap() else {
            panic!()
        };
        r
    }
    #[tokio::test]
    async fn evidence_retry_reopen_and_proof() {
        let mut f = BindingFixture::create("evidence-reopen");
        let (root, _) = opened_layout(&f, &f.binding());
        let k = presented(&f);
        let a = Arc::new(f.take_authority());
        let s = PersonalRepositoryService::new(f.deployment().clone(), a.clone()).unwrap();
        let p = show(&s, &k, candidate()).await;
        let (x, y) = tokio::join!(commit(&s, &k, &p), commit(&s, &k, &p));
        assert_eq!(x, y);
        assert!(s.shutdown().await);
        drop(s);
        let s = PersonalRepositoryService::new(f.deployment().clone(), a).unwrap();
        assert_eq!(commit(&s, &k, &p).await, x);
        let Outcome::Recovery(proof) = s.approval(&k, recover(&x)).await.unwrap() else {
            panic!()
        };
        assert_eq!(proof.decision_id(), x.decision);
        assert_eq!(proof.operation_id(), x.operation);
        assert_eq!(proof.memory_id(), "memory");
        assert!(matches!(
            s.approval(
                &k,
                Command::Recover {
                    operation: x.operation.clone(),
                    transition: CompleteCommittedActivation
                }
            )
            .await,
            Err(Failure::Inconsistent)
        ));
        let db = Connection::open(database_path(&root)).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM audit_events WHERE event_type='approval.decided'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
        db.execute("UPDATE approval_operations SET phase='settled'", [])
            .unwrap();
        assert!(matches!(
            s.approval(&k, recover(&x)).await,
            Err(Failure::Inconsistent)
        ));
    }
    #[tokio::test]
    async fn evidence_substitution_supersession_and_rejection() {
        let mut f = BindingFixture::create("evidence-conflict");
        opened_layout(&f, &f.binding());
        let k = presented(&f);
        let s = service(&mut f);
        let first = show(&s, &k, candidate()).await;
        let mut changed = first.clone();
        changed.candidate.bytes.push(1);
        assert!(matches!(
            s.approval(&k, decide(&changed)).await,
            Err(Failure::Stale)
        ));
        let mut c = candidate();
        c.action = Choice::Reject;
        let p = show(&s, &k, c).await;
        assert!(matches!(
            s.approval(&k, decide(&first)).await,
            Err(Failure::Stale)
        ));
        let receipt = commit(&s, &k, &p).await;
        assert_eq!(receipt.action, Choice::Reject);
        assert!(matches!(
            s.approval(&k, recover(&receipt)).await,
            Err(Failure::Inconsistent)
        ));
        let mut forged = p.clone();
        forged.candidate.action = Choice::Approve;
        assert!(matches!(
            s.approval(&k, decide(&forged)).await,
            Err(Failure::Conflict)
        ));
        assert!(matches!(
            s.approval(
                &k,
                Command::Decide {
                    prompt: p,
                    request: "other".into()
                }
            )
            .await,
            Err(Failure::Consumed)
        ));
    }

    #[tokio::test]
    async fn evidence_new_repository_and_partial_schema() {
        let mut f = empty_registry("approval-fresh");
        let k = presented(&f);
        let a = Arc::new(f.take_authority());
        let s = PersonalRepositoryService::new(f.deployment().clone(), a.clone()).unwrap();
        assert_eq!(
            s.provision_personal_repository(&k).await,
            Ok(PersonalRepositoryStatus::Ready)
        );
        let p = show(&s, &k, candidate()).await;
        let r = commit(&s, &k, &p).await;
        let base = f.deployment_root();
        let db_path = setup_accounts(&f)
            .query_row("SELECT database_ref FROM repositories", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap();
        let db = Connection::open(base.join(db_path)).unwrap();
        assert!(db
            .execute("UPDATE approval_decisions SET request='bad'", [])
            .is_err());
        assert!(db
            .execute("UPDATE approval_prompts SET status='pending'", [])
            .is_err());
        db.execute_batch("DROP INDEX approval_pending").unwrap();
        assert!(s.approval(&k, recover(&r)).await.is_err());
        assert!(s.inspect_personal_repository(&k).await.is_err());
    }
}

// -- MA-RUNTIME-R1 deterministic admission/execution tests --------------------

/// RT1-1: a request queued behind a gated worker expires on its admission
/// deadline (never on execution), and every permit returns afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt1_admission_expiry_under_gated_worker_releases_permits() {
    let mut fixture = BindingFixture::create("rt1-admission-expiry");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    // The gate pauses after execution starts (after-revalidate), so the
    // first request survives on its execution budget while the second
    // caller's admission budget expires on the serial queue.
    let gate = WorkerGate::after_revalidate();
    let service = Arc::new(
        gated_service(&mut fixture, &gate)
            .with_deadline_pair(Duration::from_secs(2), Duration::from_secs(10)),
    );
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    let release = gate.release_guard();
    let first = tokio::spawn({
        let service = service.clone();
        let session = session.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    // Second caller queues on the serial lock behind the gated worker;
    // its 2s admission budget must expire as RepositoryBusy.
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Err(RepositoryAccessError::RepositoryBusy)
    );
    let diagnostics = service.diagnostics();
    assert!(diagnostics.outcomes_admission_timeout >= 1);
    assert!(diagnostics.serial_queue_wait.count >= 1);
    release.release();
    assert_eq!(join(first).await, Ok(PersonalRepositoryStatus::Ready));
    await_permits(&service, 64).await;
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    await_permits(&service, 64).await;
}

/// RT1-2: genuine saturation rejects immediately with CapacityExceeded and
/// does not grow any queue (staged permits prove no hidden admission).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt1_genuine_saturation_rejects_immediately_without_queue_growth() {
    let mut fixture = BindingFixture::create("rt1-saturation");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::before_open();
    let service = Arc::new(gated_service(&mut fixture, &gate));
    let release = gate.release_guard();
    let mut tasks = Vec::new();
    for i in 1..=8usize {
        let caller = service.clone();
        let session = session.clone();
        tasks.push(tokio::spawn(async move {
            caller.inspect_personal_repository(&session).await
        }));
        await_permits(&service, 64 - i).await;
    }
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let started = Instant::now();
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Err(RepositoryAccessError::CapacityExceeded)
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "capacity rejection must be immediate, not queued"
    );
    assert_eq!(service.available_permits(), 56);
    release.release();
    for task in tasks {
        assert_eq!(join(task).await, Ok(PersonalRepositoryStatus::Ready));
    }
    await_permits(&service, 64).await;
    assert!(service.diagnostics().outcomes_capacity >= 1);
}

/// RT1-3: sequential requests on one repository never leak permits.
#[tokio::test]
async fn rt1_sequential_requests_release_permits_each_time() {
    let mut fixture = BindingFixture::create("rt1-sequential");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let service = service(&mut fixture);
    for _ in 0..5 {
        assert_eq!(
            service.inspect_personal_repository(&session).await,
            Ok(PersonalRepositoryStatus::Ready)
        );
        assert_eq!(service.available_permits(), 64);
        let listed = service
            .memory(
                &session,
                PersonalRequest::List {
                    project: None,
                    scope: None,
                    after: None,
                    limit: Some(10),
                },
            )
            .await;
        assert!(matches!(
            listed,
            Ok(super::personal::Response::Listed { .. })
        ));
        assert_eq!(service.available_permits(), 64);
    }
    let diagnostics = service.diagnostics();
    assert_eq!(diagnostics.outcomes_success, 10);
    assert!(diagnostics.resolve.count >= 30);
    // Exactly the five memory operations pass through the live-owner
    // fence; inspections carry no worker job.
    assert_eq!(diagnostics.fence_check.count, 5);
    assert_eq!(diagnostics.worker_list.count, 5);
}

/// RT1-4: concurrent callers on one repository complete serially with
/// correct results and no deadlock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt1_concurrent_requests_complete_serially() {
    let mut fixture = BindingFixture::create("rt1-concurrent");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::before_open();
    let service = Arc::new(gated_service(&mut fixture, &gate));
    let release = gate.release_guard();
    let mut tasks = Vec::new();
    // Stage admissions so the identity executor's separate ingress bound
    // cannot mask repository concurrency (the ins19 pattern).
    for i in 1..=4usize {
        let caller = service.clone();
        let session = session.clone();
        tasks.push(tokio::spawn(async move {
            caller.inspect_personal_repository(&session).await
        }));
        await_permits(&service, 64 - i).await;
    }
    tokio::task::block_in_place(|| gate.wait_entered(1));
    release.release();
    for task in tasks {
        assert_eq!(join(task).await, Ok(PersonalRepositoryStatus::Ready));
    }
    await_permits(&service, 64).await;
    assert_eq!(gate.commands_processed(), 4);
}

/// RT1-5: permits return after an injected operational error and after
/// caller cancellation while queued.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt1_permit_release_after_error_and_cancellation_while_queued() {
    let mut fixture = BindingFixture::create("rt1-release");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let authority = Arc::new(fixture.take_authority());
    // Phase A: injected operational error after admission. An external
    // writer holds the repository before any worker exists, the open
    // fails, and capacity still returns (the ins18 pattern).
    let plain = PersonalRepositoryService::new(fixture.deployment().clone(), authority.clone())
        .expect("plain service");
    assert_eq!(plain.available_permits(), 64);
    let held = acquire_repository_writer_lock(&binding, fixture.deployment()).expect("hold");
    assert_eq!(
        plain.inspect_personal_repository(&session).await,
        Err(RepositoryAccessError::RepositoryBusy)
    );
    assert_eq!(plain.available_permits(), 64);
    drop(held);
    assert_eq!(
        plain.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    assert_eq!(plain.available_permits(), 64);
    drop(plain);
    // Phase B: caller cancellation while queued behind a gated worker.
    let gate = WorkerGate::before_open();
    let service = Arc::new(
        PersonalRepositoryService::new(fixture.deployment().clone(), authority)
            .expect("gated service")
            .with_worker_gate(gate.clone()),
    );
    let release = gate.release_guard();
    let start = || {
        let service = service.clone();
        let session = session.clone();
        tokio::spawn(async move { service.inspect_personal_repository(&session).await })
    };
    let first = start();
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let queued = start();
    await_permits(&service, 62).await;
    queued.abort();
    assert!(queued.await.unwrap_err().is_cancelled());
    await_permits(&service, 63).await;
    release.release();
    assert_eq!(join(first).await, Ok(PersonalRepositoryStatus::Ready));
    await_permits(&service, 64).await;
}

/// RT1-6: execution is separable from admission. The worker pauses after
/// execution has started (post-confirmation) for longer than the whole
/// admission budget; the request still completes once released, because
/// its execution deadline runs from confirmation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt1_execution_outlives_admission_and_completes_after_release() {
    let mut fixture = BindingFixture::create("rt1-execution-split");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::after_revalidate();
    let service = Arc::new(
        gated_service(&mut fixture, &gate)
            .with_deadline_pair(Duration::from_secs(2), Duration::from_secs(10)),
    );
    // Warm the physical open (Open path; the after-revalidate gate is
    // not entered) well inside the admission budget.
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    let release = gate.release_guard();
    let pending = tokio::spawn({
        let service = service.clone();
        let session = session.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    // The revalidating worker is paused after execution started (the
    // supervisor deadline was extended to the execution deadline at
    // confirmation). Past the whole 2s admission budget the request
    // must still be pending: under the old coupled deadline it would
    // already have failed RepositoryBusy.
    let mut pending = pending;
    let outcome = tokio::time::timeout(Duration::from_secs(3), &mut pending).await;
    assert!(
        outcome.is_err(),
        "execution must not be bounded by the admission deadline"
    );
    release.release();
    assert_eq!(join(pending).await, Ok(PersonalRepositoryStatus::Ready));
    await_permits(&service, 64).await;
    assert_eq!(service.diagnostics().outcomes_admission_timeout, 0);
}

/// RT1-7: an operationally failing fence is Unavailable (503-class),
/// never Denied; a revoked session is Unauthorized (401-class), never
/// conflated with storage failures.
#[tokio::test]
async fn rt1_fence_operational_failure_is_unavailable_not_denied() {
    let mut fixture = BindingFixture::create("rt1-fence");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let authority = Arc::new(fixture.take_authority());
    let service = PersonalRepositoryService::new(fixture.deployment().clone(), authority.clone())
        .expect("matching service");
    let list = || PersonalRequest::List {
        project: None,
        scope: None,
        after: None,
        limit: Some(10),
    };
    // Simulate an operationally unavailable fence deterministically: an
    // external RESERVED lock on the accounts database makes the fence's
    // IMMEDIATE transaction fail busy (the store connection then reports
    // an operational accounts error, bounded by its 5s busy timeout),
    // while session resolves (reads) still succeed. No cross-crate test
    // seam is needed, and no production cfg(test) hook is introduced.
    let locked = Connection::open(accounts_database_path(fixture.deployment_root()))
        .expect("raw accounts connection");
    locked
        .execute_batch("BEGIN IMMEDIATE")
        .expect("hold accounts writer lock");
    assert!(matches!(
        service.memory(&session, list()).await,
        Err(PersonalError::Unavailable)
    ));
    locked
        .execute_batch("ROLLBACK")
        .expect("release accounts lock");
    drop(locked);
    // Once the lock clears, the same call succeeds.
    assert!(matches!(
        service.memory(&session, list()).await,
        Ok(super::personal::Response::Listed { .. })
    ));
    // Genuine revocation stays distinct.
    authority.logout(session.expose_secret()).expect("revoke");
    assert!(matches!(
        service.memory(&session, list()).await,
        Err(PersonalError::Unauthorized)
    ));
    await_permits(&service, 64).await;
}

/// RT1-8: reopening the deployment (new authority + service) after
/// revocation denies the pre-restart secret while a fresh login works.
/// Process-restart session persistence itself is covered by
/// `sigterm_shutdown_and_restart_preserve_the_account` in
/// ma-server's auth_runtime_lifecycle tests.
#[tokio::test]
async fn rt1_restart_reopen_stale_secret_denied_new_secret_works() {
    let mut fixture = BindingFixture::create("rt1-restart");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let stale = presented(&fixture);
    let first = service(&mut fixture);
    assert_eq!(
        first.inspect_personal_repository(&stale).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    drop(first);
    let authority = PasswordAuthority::open(fixture.deployment()).expect("reopen authority");
    authority
        .logout(stale.expose_secret())
        .expect("revoke stale");
    let issued = authority
        .login(
            "ada@example.test",
            "correct horse battery staple",
            None,
            super::tests::AUDIENCE,
        )
        .expect("fresh login");
    let fresh = SessionSecret::from_presented(issued.secret().expose_secret()).expect("fresh");
    let reopened =
        PersonalRepositoryService::new(fixture.deployment().clone(), Arc::new(authority))
            .expect("reopened service");
    assert_eq!(
        reopened.inspect_personal_repository(&stale).await,
        Err(RepositoryAccessError::AuthenticationRequired)
    );
    assert_eq!(
        reopened.inspect_personal_repository(&fresh).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
}

/// RT1-10 (service half): small custom deadlines are honored. The
/// runtime-config validation half lives in runtime/tests.rs
/// (`rt1_timeout_config_validation_rejects_zero_and_over_max`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rt1_small_custom_admission_deadline_is_honored() {
    let mut fixture = BindingFixture::create("rt1-small-deadline");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = presented(&fixture);
    let gate = WorkerGate::before_open();
    let service = Arc::new(
        gated_service(&mut fixture, &gate)
            .with_deadline_pair(Duration::from_millis(150), Duration::from_secs(10)),
    );
    let release = gate.release_guard();
    let started = Instant::now();
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Err(RepositoryAccessError::RepositoryBusy)
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the small admission deadline must bound the wait"
    );
    release.release();
    await_permits(&service, 64).await;
}
