//! RTO-01 to RTO-32 acceptance tests for the managed repository runtime.
//!
//! Every test uses a real isolated temporary deployment and genuine
//! authority-generated bindings. No production data is touched. Controlled
//! test-only seams provide ordering and faults; every wait has a deadline and
//! every gate has a failure-safe release.

#![allow(clippy::too_many_lines)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use ma_identity::{
    DeploymentRoot, PersonalRepositoryResolution, SessionSecret, VerifiedRepositoryBinding,
};
use rusqlite::params;

use super::{
    RepositoryRuntime, RepositoryRuntimeConfig, RepositoryRuntimeError, RepositoryRuntimeSnapshot,
};
use crate::ids::new_uuid7;
use crate::repository::identity::RepositoryIdentityRecord;
use crate::repository::tests::{
    database_path, locked_layout, opened_layout, write_v2_database, BindingFixture, AUDIENCE,
};
use crate::test_support::WorkerGate;

#[cfg(target_os = "linux")]
use crate::repository::tests::open_descriptors;

const JOIN_LIMIT: Duration = Duration::from_secs(60);

fn five_seconds() -> Duration {
    Duration::from_secs(5)
}

fn config(
    max_repositories: usize,
    max_concurrent_openings: usize,
    max_operations: usize,
    admission_timeout: Duration,
) -> RepositoryRuntimeConfig {
    RepositoryRuntimeConfig {
        max_repositories,
        max_concurrent_openings,
        max_operations_per_repository: max_operations,
        admission_timeout,
        execution_timeout: Duration::from_secs(5),
        idle_timeout: Duration::from_secs(300),
        shutdown_timeout: Duration::from_secs(15),
        worker_gate: None,
    }
}

fn gated(mut settings: RepositoryRuntimeConfig, gate: &Arc<WorkerGate>) -> RepositoryRuntimeConfig {
    settings.worker_gate = Some(gate.clone());
    settings
}

/// A runtime on one deployment.
fn runtime_with(
    deployment: &DeploymentRoot,
    settings: RepositoryRuntimeConfig,
) -> RepositoryRuntime {
    RepositoryRuntime::new(deployment.clone(), settings).expect("runtime")
}

fn is_baseline(snapshot: &RepositoryRuntimeSnapshot, repositories: usize, openings: usize) -> bool {
    snapshot.opening == 0
        && snapshot.ready == 0
        && snapshot.draining == 0
        && snapshot.active_workers == 0
        && snapshot.admitted_waiters == 0
        && snapshot.available_repository_slots == repositories
        && snapshot.available_opening_slots == openings
}

/// Bounded observation of an eventual supervisor state. It is an observation
/// with a deadline, never a sleep-based correctness assertion.
async fn eventually(
    runtime: &RepositoryRuntime,
    what: &str,
    predicate: impl Fn(&RepositoryRuntimeSnapshot) -> bool,
) -> RepositoryRuntimeSnapshot {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let snapshot = runtime.snapshot().await.expect("snapshot");
        if predicate(&snapshot) {
            return snapshot;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {snapshot:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Bounded join.
async fn join<T>(handle: tokio::task::JoinHandle<T>) -> T {
    tokio::time::timeout(JOIN_LIMIT, handle)
        .await
        .expect("the task did not finish before its deadline")
        .expect("the task did not panic")
}

/// A second genuine account staged in the isolated accounts fixture.
///
/// `ma-identity` exposes no second-account creation API in this unit, so the
/// rows are inserted directly while the authority is closed, exactly as the
/// existing repository fixtures stage registry states. The session secret is
/// hashed with the production `SessionSecret::digest`, and the binding is then
/// produced by the genuine resolver, never constructed.
struct SecondAccount {
    binding: VerifiedRepositoryBinding,
    secret: SessionSecret,
    owner: String,
}

/// Resolves one genuine active binding through the real authority.
fn resolve_active(fixture: &BindingFixture, secret: &SessionSecret) -> VerifiedRepositoryBinding {
    match crate::repository::tests::block_on(
        fixture
            .authority()
            .resolve_personal_repository_async(secret.expose_secret(), AUDIENCE),
    )
    .expect("resolution")
    {
        PersonalRepositoryResolution::Active(binding) => binding,
        other => panic!("expected an active binding, got {other:?}"),
    }
}

/// Stages one additional account in the isolated accounts fixture.
///
/// `ma-identity` exposes no second-account creation API in this unit, so the
/// rows are inserted directly while the authority is closed, exactly as the
/// existing repository fixtures stage registry states. The session secret is
/// hashed with the production `SessionSecret::digest`. The binding is always
/// produced by the genuine resolver, never constructed.
fn stage_second_user(
    fixture: &mut BindingFixture,
    tag: &str,
    with_repository: bool,
) -> (String, SessionSecret) {
    let repository_id = new_uuid7();
    let root_ref = format!("repositories/{repository_id}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");
    let raw_secret = format!("{}{}", new_uuid7(), new_uuid7()).replace('-', "");
    let secret = SessionSecret::from_presented(&raw_secret).expect("second session secret");
    let token_hash = secret.digest();
    let owner = format!("second-user-{tag}");
    let principal = format!("second-principal-{tag}");
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let expires = (chrono::Utc::now() + chrono::Duration::hours(1))
        .format("%Y-%m-%dT%H:%M:%SZ")
        .to_string();
    fixture.with_connection(|connection| {
        connection
            .execute(
                "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, 'Second User', 'active', ?4, ?4)",
                params![owner, principal, format!("{tag}@example.test"), now],
            )
            .expect("second user");
        connection
            .execute(
                "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, \
                 created_at, expires_at, idle_expires_at, last_used_at) \
                 VALUES (?1, ?2, ?3, 'password', ?4, ?5, ?5, ?4)",
                params![format!("session-{tag}"), owner, token_hash, now, expires],
            )
            .expect("second session");
        if with_repository {
            connection
                .execute(
                    "INSERT INTO repositories(repository_id, kind, owner_id, root_ref, database_ref, \
                     provisioning_state, created_at, activated_at) \
                     VALUES (?1, 'user', ?2, ?3, ?4, 'active', ?5, ?5)",
                    params![repository_id, owner, root_ref, database_ref, now],
                )
                .expect("second repository");
        }
    });
    (owner, secret)
}

fn stage_second_account(fixture: &mut BindingFixture, tag: &str) -> SecondAccount {
    let (owner, secret) = stage_second_user(fixture, tag, true);
    let binding = resolve_active(fixture, &secret);
    SecondAccount {
        binding,
        secret,
        owner,
    }
}

/// Creates the physical layout and a matching v2 database for one account.
fn layout_for(
    fixture: &BindingFixture,
    binding: &VerifiedRepositoryBinding,
    owner: &str,
) -> std::path::PathBuf {
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let record = RepositoryIdentityRecord::new(
        binding.repository_id(),
        &new_uuid7(),
        owner,
        "2026-12-18T12:00:00Z",
    )
    .expect("identity record");
    write_v2_database(&database_path(&root), &record);
    root
}

#[tokio::test]
async fn rto_01_valid_deployment_constructs_an_empty_runtime() {
    let fixture = BindingFixture::create("rto-01");
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let snapshot = runtime.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.opening, 0);
    assert_eq!(snapshot.ready, 0);
    assert_eq!(snapshot.draining, 0);
    assert_eq!(snapshot.active_workers, 0);
    assert_eq!(snapshot.admitted_waiters, 0);
    assert_eq!(snapshot.available_repository_slots, 8);
    assert_eq!(snapshot.available_opening_slots, 2);
}

#[tokio::test]
async fn rto_02_invalid_capacity_and_timeout_configurations_are_rejected() {
    let fixture = BindingFixture::create("rto-02");
    let deployment = fixture.deployment();
    let excessive = Duration::from_secs(3601);
    let cases = [
        config(0, 0, 8, five_seconds()),
        config(8, 0, 8, five_seconds()),
        config(2, 3, 8, five_seconds()),
        config(8, 2, 0, five_seconds()),
        config(8, 2, 8, Duration::ZERO),
        config(8, 2, 8, excessive),
        config(8, 2, 8, Duration::MAX),
        config(65, 2, 8, five_seconds()),
        config(8, 2, 9, five_seconds()),
        // Independently excessive settings are each rejected.
        config(8, 3, 8, five_seconds()),
        config(1, 1, 9, five_seconds()),
        config(9, 2, 1, five_seconds()),
    ];
    for settings in cases {
        assert!(
            matches!(
                RepositoryRuntime::new(deployment.clone(), settings),
                Err(RepositoryRuntimeError::InvalidConfiguration)
            ),
            "an invalid configuration must be rejected before thread creation"
        );
    }
    // A reduced but valid configuration is accepted.
    let reduced = runtime_with(deployment, config(2, 1, 2, Duration::from_millis(100)));
    let snapshot = reduced.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.available_repository_slots, 2);
    assert_eq!(snapshot.available_opening_slots, 1);
}

/// RT1-10 (config half): the execution budget follows the same
/// validation as admission: zero and over-max values are rejected, small
/// custom values are honored. Service-side small-value behavior is in
/// access_tests (`rt1_small_custom_admission_deadline_is_honored`).
#[tokio::test]
async fn rt1_timeout_config_validation_rejects_zero_and_over_max_execution() {
    let fixture = BindingFixture::create("rt1-timeout-config");
    let deployment = fixture.deployment();
    for bad in [Duration::ZERO, Duration::from_secs(3601), Duration::MAX] {
        let mut settings = config(8, 2, 8, five_seconds());
        settings.execution_timeout = bad;
        assert!(
            matches!(
                RepositoryRuntime::new(deployment.clone(), settings),
                Err(RepositoryRuntimeError::InvalidConfiguration)
            ),
            "execution timeout {bad:?} must be rejected"
        );
    }
    let mut settings = config(8, 2, 8, five_seconds());
    settings.execution_timeout = Duration::from_millis(100);
    let runtime = runtime_with(deployment, settings);
    let snapshot = runtime.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.available_repository_slots, 8);
}

#[tokio::test]
async fn rto_03_mismatched_deployment_fails_before_repository_opening() {
    let first = BindingFixture::create("rto-03-a");
    let second = BindingFixture::create("rto-03-b");
    // The second binding has no physical repository at all. A deployment check
    // that ran after opening would therefore report a path or repository error.
    let foreign = second.binding();
    let runtime = runtime_with(first.deployment(), RepositoryRuntimeConfig::mvp_defaults());
    let error = runtime
        .ensure_open(foreign)
        .await
        .expect_err("foreign binding");
    assert_eq!(error, RepositoryRuntimeError::ConfigurationMismatch);
    let snapshot = runtime.snapshot().await.expect("snapshot");
    assert!(is_baseline(&snapshot, 8, 2));
}

#[tokio::test]
async fn rto_05_valid_binding_opens_an_existing_repository() {
    let fixture = BindingFixture::create("rto-05");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let receipt = runtime.ensure_open(binding).await.expect("opening");
    assert_eq!(runtime.snapshot().await.expect("snapshot").ready, 1);
    assert_eq!(format!("{receipt:?}"), "RepositoryOpenReceipt { <opaque> }");
}

#[tokio::test]
async fn rto_06_opening_uses_the_accepted_2b_path_without_alternate_sqlite_access() {
    // Structural: the runtime sources contain exactly one opener call and no
    // direct SQLite connection construction.
    let sources = [
        ("mod.rs", include_str!("mod.rs")),
        ("supervisor.rs", include_str!("supervisor.rs")),
        ("worker.rs", include_str!("worker.rs")),
    ];
    let mut opener_calls = 0;
    for (name, source) in sources {
        opener_calls += source.matches("open_existing_repository(").count();
        assert!(
            !source.contains("Connection::open"),
            "{name} must not open SQLite directly"
        );
    }
    assert_eq!(opener_calls, 1, "one accepted opener call site");

    // Runtime: an unsupported schema is rejected through that path and
    // preserved unchanged.
    let fixture = BindingFixture::create("rto-06");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let database = database_path(&root);
    std::fs::remove_file(&database).expect("remove placeholder");
    {
        let connection = rusqlite::Connection::open(&database).expect("legacy database");
        connection
            .execute_batch(crate::operational::SCHEMA_V1)
            .expect("legacy schema");
        connection
            .execute_batch("PRAGMA user_version = 1;")
            .expect("legacy version");
    }
    let bytes = std::fs::read(&database).expect("database bytes");
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let error = runtime
        .ensure_open(binding)
        .await
        .expect_err("legacy schema");
    assert_eq!(error, RepositoryRuntimeError::VerificationFailed);
    assert_eq!(std::fs::read(&database).expect("bytes"), bytes);
    eventually(&runtime, "failed entry retired", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
}

#[tokio::test]
async fn rto_07_receipt_discloses_no_internal_identity_or_resource() {
    let fixture = BindingFixture::create("rto-07");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let repository_id = binding.repository_id().to_owned();
    let owner = binding.owner_user_id().to_owned();
    let principal = binding.owner_principal_id().to_owned();
    let deployment = fixture.deployment_root().display().to_string();
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let receipt = runtime.ensure_open(binding).await.expect("opening");
    for text in [format!("{receipt:?}"), format!("{receipt:?}")] {
        assert!(!text.contains(&repository_id));
        assert!(!text.contains(&owner));
        assert!(!text.contains(&principal));
        assert!(!text.contains(&deployment));
        assert!(!text.contains("sqlite"));
    }
}

#[tokio::test]
async fn rto_08_same_repository_id_under_different_deployments_cannot_share_an_entry() {
    let first = BindingFixture::create("rto-08-a");
    let mut second = BindingFixture::create("rto-08-b");
    let shared_id = first.binding().repository_id().to_owned();
    let root_ref = format!("repositories/{shared_id}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");
    second.with_connection(|connection| {
        connection
            .execute(
                "UPDATE repositories SET repository_id = ?1, root_ref = ?2, database_ref = ?3",
                params![shared_id, root_ref, database_ref],
            )
            .expect("align the second registry row");
    });
    let first_binding = first.binding();
    let second_binding = second.binding();
    assert_eq!(
        first_binding.repository_id(),
        second_binding.repository_id()
    );
    opened_layout(&first, &first_binding);
    opened_layout(&second, &second_binding);

    let runtime = runtime_with(first.deployment(), RepositoryRuntimeConfig::mvp_defaults());
    let _receipt = runtime.ensure_open(first_binding).await.expect("first");
    let error = runtime
        .ensure_open(second_binding)
        .await
        .expect_err("a foreign deployment cannot share the entry");
    assert_eq!(error, RepositoryRuntimeError::ConfigurationMismatch);
    assert_eq!(runtime.snapshot().await.expect("snapshot").ready, 1);

    // The second deployment's runtime opens its own entry with the same ID.
    let other_runtime = runtime_with(second.deployment(), RepositoryRuntimeConfig::mvp_defaults());
    let _other = other_runtime
        .ensure_open(second.binding())
        .await
        .expect("separate opening");
    assert_eq!(other_runtime.snapshot().await.expect("snapshot").ready, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_09_and_10_multiple_requests_cause_one_opening_and_one_generation() {
    let fixture = BindingFixture::create("rto-09");
    let first_binding = fixture.binding();
    opened_layout(&fixture, &first_binding);
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();
    let bindings: Vec<_> = (0..4).map(|_| fixture.binding()).collect();
    let mut tasks = Vec::new();
    for binding in bindings {
        let runtime = runtime.clone();
        tasks.push(tokio::spawn(
            async move { runtime.ensure_open(binding).await },
        ));
    }
    tokio::task::block_in_place(|| gate.wait_entered(1));
    eventually(&runtime, "four admitted callers", |snapshot| {
        snapshot.admitted_waiters == 4 && snapshot.active_workers == 1
    })
    .await;
    let snapshot = runtime.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.opening, 1);
    assert_eq!(snapshot.active_workers, 1, "exactly one physical opening");
    assert_eq!(snapshot.available_opening_slots, 1);

    release.release();
    let mut generations = Vec::new();
    for task in tasks {
        let receipt = join(task).await.expect("opening");
        generations.push(receipt.generation);
    }
    assert!(
        generations.windows(2).all(|pair| pair[0] == pair[1]),
        "all successful waiters share one generation: {generations:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_11_different_repositories_overlap_physically() {
    let mut fixture = BindingFixture::create("rto-11");
    let first_binding = fixture.binding();
    opened_layout(&fixture, &first_binding);
    let second = stage_second_account(&mut fixture, "rto-11");
    layout_for(&fixture, &second.binding, &second.owner);
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();

    let first = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(first_binding).await }
    });
    let second_task = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(second.binding).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(2));
    let snapshot = runtime.snapshot().await.expect("snapshot");
    assert_eq!(
        snapshot.opening, 2,
        "both are inside their opening interval"
    );
    assert_eq!(snapshot.active_workers, 2);
    assert_eq!(snapshot.available_opening_slots, 0);

    release.release();
    join(first).await.expect("first");
    join(second_task).await.expect("second");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_12_a_third_physical_opening_cannot_exceed_capacity() {
    let mut fixture = BindingFixture::create("rto-12");
    let first_binding = fixture.binding();
    opened_layout(&fixture, &first_binding);
    let second = stage_second_account(&mut fixture, "rto-12b");
    layout_for(&fixture, &second.binding, &second.owner);
    let third = stage_second_account(&mut fixture, "rto-12c");
    layout_for(&fixture, &third.binding, &third.owner);
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();

    let first = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(first_binding).await }
    });
    let second_task = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(second.binding).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(2));
    let third_task = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(third.binding).await }
    });
    eventually(&runtime, "third reserved but not dispatched", |snapshot| {
        snapshot.opening == 3 && snapshot.active_workers == 2
    })
    .await;
    assert_eq!(gate.entered(), 2, "peak physical openings is two");

    release.release();
    join(first).await.expect("first");
    join(second_task).await.expect("second");
    join(third_task)
        .await
        .expect("third progresses when a slot frees");
}

#[tokio::test]
async fn rto_13_eight_managed_entries_exhaust_capacity() {
    let mut fixture = BindingFixture::create("rto-13");
    let first_binding = fixture.binding();
    opened_layout(&fixture, &first_binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let mut receipts = vec![runtime.ensure_open(first_binding).await.expect("first")];
    for index in 0..7 {
        let account = stage_second_account(&mut fixture, &format!("rto-13-{index}"));
        layout_for(&fixture, &account.binding, &account.owner);
        receipts.push(
            runtime
                .ensure_open(account.binding)
                .await
                .expect("managed entry"),
        );
    }
    let snapshot = runtime.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.ready, 8);
    assert_eq!(snapshot.available_repository_slots, 0);

    let ninth = stage_second_account(&mut fixture, "rto-13-ninth");
    layout_for(&fixture, &ninth.binding, &ninth.owner);
    let error = runtime
        .ensure_open(ninth.binding)
        .await
        .expect_err("ninth entry is rejected");
    assert_eq!(error, RepositoryRuntimeError::CapacityExceeded);

    runtime
        .retire_entry(&receipts[0])
        .await
        .expect("retire one entry");
    eventually(&runtime, "one slot returns", |snapshot| {
        snapshot.ready == 7 && snapshot.available_repository_slots == 1
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_14_admission_bounds_are_enforced() {
    let fixture = BindingFixture::create("rto-14");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(config(2, 2, 4, five_seconds()), &gate),
    ));
    let release = gate.release_guard();
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let binding = fixture.binding();
        let runtime = runtime.clone();
        tasks.push(tokio::spawn(
            async move { runtime.ensure_open(binding).await },
        ));
    }
    tokio::task::block_in_place(|| gate.wait_entered(1));
    eventually(&runtime, "four admitted", |snapshot| {
        snapshot.admitted_waiters == 4
    })
    .await;
    let overflow = fixture.binding();
    let error = runtime
        .ensure_open(overflow)
        .await
        .expect_err("per-key bound is full");
    assert_eq!(error, RepositoryRuntimeError::CapacityExceeded);
    release.release();
    for task in tasks {
        join(task).await.expect("waiting caller");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_15_admission_deadline_expiry_releases_reservations() {
    let fixture = BindingFixture::create("rto-15");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(config(8, 2, 8, Duration::from_millis(150)), &gate),
    ));
    let release = gate.release_guard();
    let caller = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(binding).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let error = join(caller).await.expect_err("the deadline expires");
    assert_eq!(error, RepositoryRuntimeError::AdmissionTimeout);
    release.release();
    // The orphaned worker is retired once it finishes; nothing late is published.
    eventually(&runtime, "baseline after expiry", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
}

#[tokio::test]
async fn rto_16_external_writer_contention_returns_typed_failure() {
    let fixture = BindingFixture::create("rto-16");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let held = crate::repository::writer_lock::acquire_repository_writer_lock(
        &binding,
        fixture.deployment(),
    )
    .expect("hold writer lock");
    let error = runtime
        .ensure_open(fixture.binding())
        .await
        .expect_err("contended");
    assert_eq!(error, RepositoryRuntimeError::RepositoryBusy);
    drop(held);
    eventually(&runtime, "contended entry retired", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
    runtime
        .ensure_open(fixture.binding())
        .await
        .expect("retry succeeds");
}

#[tokio::test]
async fn rto_17_and_18_ready_worker_retains_lock_and_connection() {
    let fixture = BindingFixture::create("rto-17");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let _receipt = runtime.ensure_open(binding).await.expect("opening");
    let contention = crate::repository::writer_lock::acquire_repository_writer_lock(
        &fixture.binding(),
        fixture.deployment(),
    );
    assert!(matches!(
        contention,
        Err(crate::repository::RepositoryError::WriterBusy)
    ));
    #[cfg(target_os = "linux")]
    assert!(
        open_descriptors(&database_path(&root)) >= 1,
        "the ready worker retains its connection"
    );
}

#[tokio::test]
async fn rto_19_controlled_retirement_closes_connection_and_releases_lock() {
    let fixture = BindingFixture::create("rto-19");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let receipt = runtime.ensure_open(binding).await.expect("opening");
    runtime.retire_entry(&receipt).await.expect("retire");
    eventually(&runtime, "retired", |snapshot| is_baseline(snapshot, 8, 2)).await;
    #[cfg(target_os = "linux")]
    assert_eq!(open_descriptors(&database_path(&root)), 0);
    let relocked = crate::repository::writer_lock::acquire_repository_writer_lock(
        &fixture.binding(),
        fixture.deployment(),
    )
    .expect("lock released");
    drop(relocked);
}

#[tokio::test]
async fn rto_20_retained_snapshot_detects_same_path_database_replacement() {
    let fixture = BindingFixture::create("rto-20");
    let binding = fixture.binding();
    let (root, record) = opened_layout(&fixture, &binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let _receipt = runtime
        .ensure_open(fixture.binding())
        .await
        .expect("opening");
    let database = database_path(&root);
    std::fs::rename(&database, database.with_extension("old")).expect("move database");
    write_v2_database(&database, &record);
    let error = runtime
        .ensure_open(fixture.binding())
        .await
        .expect_err("replacement is detected");
    assert_eq!(error, RepositoryRuntimeError::VerificationFailed);
    eventually(&runtime, "invalid entry retired", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
}

#[tokio::test]
async fn rto_21_detectable_lock_replacement_invalidates_the_association() {
    let fixture = BindingFixture::create("rto-21");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let _receipt = runtime
        .ensure_open(fixture.binding())
        .await
        .expect("opening");
    let lock = fixture
        .deployment_root()
        .join("repositories")
        .join(binding.repository_id())
        .join(".state")
        .join("locks")
        .join("writer.lock");
    let original = lock.with_extension("original");
    std::fs::rename(&lock, &original).expect("retain the original lock file");
    std::fs::write(&lock, b"replacement").expect("substitute lock file");
    let error = runtime
        .ensure_open(fixture.binding())
        .await
        .expect_err("lock replacement is detected");
    assert_eq!(error, RepositoryRuntimeError::VerificationFailed);
    eventually(&runtime, "replaced entry retired", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
    // The original held lock was released.
    {
        use fs2::FileExt;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&original)
            .expect("original lock");
        file.try_lock_exclusive().expect("original lock released");
        file.unlock().expect("unlock");
    }
}

#[tokio::test]
async fn rto_22_association_mismatch_cannot_join_an_existing_entry() {
    let mut fixture = BindingFixture::create("rto-22");
    let first_binding = fixture.binding();
    opened_layout(&fixture, &first_binding);
    let (second_owner, second_secret) = stage_second_user(&mut fixture, "rto-22-second", false);
    let repository_id = first_binding.repository_id().to_owned();
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let _receipt = runtime
        .ensure_open(first_binding)
        .await
        .expect("first opening");

    // Reassign the one registry row to the second genuine account, keeping the
    // key identical. The resolver then produces a conflicting association.
    fixture.with_connection(|connection| {
        connection
            .execute(
                "UPDATE repositories SET owner_id = ?1 WHERE repository_id = ?2",
                params![second_owner, repository_id],
            )
            .expect("reassign registry owner");
    });
    let conflicting = resolve_active(&fixture, &second_secret);
    let error = runtime
        .ensure_open(conflicting)
        .await
        .expect_err("conflicting association");
    assert_eq!(error, RepositoryRuntimeError::AssociationMismatch);
    assert_eq!(
        runtime.snapshot().await.expect("snapshot").ready,
        1,
        "the valid entry is not disrupted"
    );
}

#[tokio::test]
async fn rto_23_stale_generation_completion_cannot_overwrite_a_newer_entry() {
    let fixture = BindingFixture::create("rto-23");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let old = runtime.ensure_open(fixture.binding()).await.expect("old");
    runtime.retire_entry(&old).await.expect("retire old");
    eventually(&runtime, "old entry gone", |snapshot| {
        snapshot.ready == 0 && snapshot.active_workers == 0
    })
    .await;
    let current = runtime
        .ensure_open(fixture.binding())
        .await
        .expect("new generation");
    assert_ne!(current.generation, old.generation);
    let before = runtime.snapshot().await.expect("snapshot");
    runtime
        .inject_stale_completion(&old)
        .await
        .expect("stale delivered");
    let after = runtime.snapshot().await.expect("snapshot");
    assert_eq!(before, after, "the stale completion changed nothing");
    assert_eq!(after.ready, 1);
    // The newer entry still owns its lock.
    assert!(matches!(
        crate::repository::writer_lock::acquire_repository_writer_lock(
            &fixture.binding(),
            fixture.deployment()
        ),
        Err(crate::repository::RepositoryError::WriterBusy)
    ));
}

#[tokio::test]
async fn rto_24_receipt_from_a_different_runtime_is_rejected() {
    let first = BindingFixture::create("rto-24-a");
    let second = BindingFixture::create("rto-24-b");
    let first_binding = first.binding();
    let second_binding = second.binding();
    opened_layout(&first, &first_binding);
    opened_layout(&second, &second_binding);
    let first_runtime = runtime_with(first.deployment(), RepositoryRuntimeConfig::mvp_defaults());
    let second_runtime = runtime_with(second.deployment(), RepositoryRuntimeConfig::mvp_defaults());
    let _local = first_runtime
        .ensure_open(first_binding)
        .await
        .expect("local entry");
    let foreign = second_runtime
        .ensure_open(second_binding)
        .await
        .expect("foreign entry");
    assert_ne!(foreign.runtime_id(), 0);
    let error = first_runtime
        .retire_entry(&foreign)
        .await
        .expect_err("foreign receipt");
    assert_eq!(error, RepositoryRuntimeError::StaleGeneration);
    assert_eq!(
        first_runtime.snapshot().await.expect("snapshot").ready,
        1,
        "the local entry survives"
    );
}

#[tokio::test]
async fn rto_25_worker_creation_failure_restores_reservations() {
    let fixture = BindingFixture::create("rto-25");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    runtime.fail_next_spawn();
    let error = runtime
        .ensure_open(fixture.binding())
        .await
        .expect_err("spawn failure");
    assert_eq!(error, RepositoryRuntimeError::WorkerUnavailable);
    let snapshot = runtime.snapshot().await.expect("snapshot");
    assert!(is_baseline(&snapshot, 8, 2));
    runtime
        .ensure_open(fixture.binding())
        .await
        .expect("retry succeeds");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_26_physical_opening_failure_notifies_waiters_and_permits_reopening() {
    let fixture = BindingFixture::create("rto-26");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let database = database_path(&root);
    let valid = std::fs::read(&database).expect("valid bytes");
    {
        let connection = rusqlite::Connection::open(&database).expect("raw");
        connection
            .execute_batch("DROP INDEX ix_repository_audit_request;")
            .expect("tamper");
    }
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();
    let first_binding = fixture.binding();
    let second_binding = fixture.binding();
    let first = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(first_binding).await }
    });
    let second = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(second_binding).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    eventually(&runtime, "both waiters", |snapshot| {
        snapshot.admitted_waiters == 2
    })
    .await;
    release.release();
    for task in [first, second] {
        assert_eq!(
            join(task).await.expect_err("typed failure"),
            RepositoryRuntimeError::VerificationFailed
        );
    }
    eventually(&runtime, "entry retired", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
    std::fs::write(&database, &valid).expect("repair fixture");
    runtime
        .ensure_open(fixture.binding())
        .await
        .expect("reopening after repair");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_27_caller_cancellation_does_not_release_running_worker_capacity() {
    let fixture = BindingFixture::create("rto-27");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();
    let caller = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(binding).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    caller.abort();
    let cancelled = tokio::time::timeout(JOIN_LIMIT, caller)
        .await
        .expect("the aborted caller settles")
        .expect_err("the caller was aborted");
    assert!(cancelled.is_cancelled());
    let snapshot = runtime.snapshot().await.expect("snapshot");
    assert_eq!(snapshot.active_workers, 1, "the worker still runs");
    assert_eq!(snapshot.available_opening_slots, 1, "capacity is charged");
    release.release();
    eventually(
        &runtime,
        "worker retired after all callers left",
        |snapshot| is_baseline(snapshot, 8, 2),
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_28_cancellation_of_all_waiting_callers_leaves_no_orphan_worker() {
    // Before dispatch: one gated opening occupies the only physical slot, so a
    // second key is reserved without a worker; cancelling it removes it.
    let mut fixture = BindingFixture::create("rto-28");
    let first_binding = fixture.binding();
    opened_layout(&fixture, &first_binding);
    let second = stage_second_account(&mut fixture, "rto-28-second");
    layout_for(&fixture, &second.binding, &second.owner);
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(config(8, 1, 8, five_seconds()), &gate),
    ));
    let release = gate.release_guard();
    let first = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(first_binding).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let reserved = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(second.binding).await }
    });
    eventually(&runtime, "second reserved without a worker", |snapshot| {
        snapshot.opening == 2 && snapshot.active_workers == 1
    })
    .await;
    reserved.abort();
    let _ = tokio::time::timeout(JOIN_LIMIT, reserved)
        .await
        .expect("reserved caller settles");
    eventually(&runtime, "reserved entry removed", |snapshot| {
        snapshot.opening == 1 && snapshot.admitted_waiters == 1
    })
    .await;
    release.release();
    let receipt = join(first).await.expect("first opening");
    eventually(&runtime, "the surviving entry is managed", |snapshot| {
        snapshot.ready == 1 && snapshot.active_workers == 1 && snapshot.admitted_waiters == 0
    })
    .await;
    runtime.retire_entry(&receipt).await.expect("retire");
    eventually(&runtime, "baseline after orphan cleanup", |snapshot| {
        is_baseline(snapshot, 8, 1)
    })
    .await;
    let relocked = crate::repository::writer_lock::acquire_repository_writer_lock(
        &fixture.binding(),
        fixture.deployment(),
    )
    .expect("lock free");
    drop(relocked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_29_controlled_panic_after_successful_opening_releases_resources() {
    let fixture = BindingFixture::create("rto-29");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let gate = WorkerGate::after_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();
    let opening = fixture.binding();
    let caller = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.ensure_open(opening).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));

    // Real resources are held before the panic.
    assert!(matches!(
        crate::repository::writer_lock::acquire_repository_writer_lock(
            &fixture.binding(),
            fixture.deployment()
        ),
        Err(crate::repository::RepositoryError::WriterBusy)
    ));
    #[cfg(target_os = "linux")]
    assert!(open_descriptors(&database_path(&root)) >= 1);

    release.release_with_panic();
    let error = join(caller).await.expect_err("panicked worker");
    assert_eq!(error, RepositoryRuntimeError::WorkerFailed);
    eventually(&runtime, "panic cleaned up", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
    #[cfg(target_os = "linux")]
    assert_eq!(open_descriptors(&database_path(&root)), 0);
    let relocked = crate::repository::writer_lock::acquire_repository_writer_lock(
        &fixture.binding(),
        fixture.deployment(),
    )
    .expect("lock released");
    drop(relocked);
    runtime
        .ensure_open(fixture.binding())
        .await
        .expect("recovery opening");
}

#[tokio::test]
async fn rto_30_runtime_teardown_releases_ownership_and_permits_restart() {
    let fixture = BindingFixture::create("rto-30");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    {
        let runtime = runtime_with(
            fixture.deployment(),
            RepositoryRuntimeConfig::mvp_defaults(),
        );
        let _receipt = runtime
            .ensure_open(fixture.binding())
            .await
            .expect("opening");
    }
    let relocked = crate::repository::writer_lock::acquire_repository_writer_lock(
        &fixture.binding(),
        fixture.deployment(),
    )
    .expect("teardown released the writer lock");
    drop(relocked);
    let restarted = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    restarted
        .ensure_open(fixture.binding())
        .await
        .expect("restart can reopen");
}

#[tokio::test]
async fn rto_31_diagnostics_and_metrics_contain_no_sensitive_identifiers() {
    let fixture = BindingFixture::create("rto-31");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let canaries = [
        binding.repository_id().to_owned(),
        binding.owner_user_id().to_owned(),
        binding.owner_principal_id().to_owned(),
        fixture.deployment_root().display().to_string(),
    ];
    let runtime = runtime_with(
        fixture.deployment(),
        RepositoryRuntimeConfig::mvp_defaults(),
    );
    let receipt = runtime
        .ensure_open(fixture.binding())
        .await
        .expect("opening");
    let snapshot = runtime.snapshot().await.expect("snapshot");
    let texts = [
        format!("{receipt:?}"),
        format!("{snapshot:?}"),
        format!("{}", RepositoryRuntimeError::WorkerFailed),
        format!("{:?}", RepositoryRuntimeError::WorkerFailed),
        format!("{}", RepositoryRuntimeError::VerificationFailed),
        format!("{:?}", RepositoryRuntimeError::VerificationFailed),
        format!("{}", RepositoryRuntimeError::ConfigurationMismatch),
        format!("{:?}", RepositoryRuntimeError::ConfigurationMismatch),
    ];
    for text in texts {
        for canary in &canaries {
            assert!(!text.contains(canary), "a diagnostic disclosed a canary");
        }
        assert!(!text.to_ascii_lowercase().contains("sqlite"));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_r1_01_cancelled_caller_then_rejoiner_is_served_each_cycle() {
    let fixture = BindingFixture::create("rto-r1-01");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let gate = WorkerGate::before_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    for cycle in 0..2 {
        if cycle > 0 {
            gate.reset();
        }
        let release = gate.release_guard();
        let first = tokio::spawn({
            let runtime = runtime.clone();
            let binding = fixture.binding();
            async move { runtime.ensure_open(binding).await }
        });
        tokio::task::block_in_place(|| gate.wait_entered(1));
        first.abort();
        let cancelled = tokio::time::timeout(JOIN_LIMIT, first)
            .await
            .expect("the aborted caller settles")
            .expect_err("the caller was aborted");
        assert!(cancelled.is_cancelled(), "cycle {cycle}");
        // Wake the supervisor so it prunes the departed caller.
        let _ = runtime.snapshot().await.expect("snapshot");
        let rejoiner = tokio::spawn({
            let runtime = runtime.clone();
            let binding = fixture.binding();
            async move { runtime.ensure_open(binding).await }
        });
        eventually(&runtime, "rejoiner admitted", |snapshot| {
            snapshot.admitted_waiters == 1
        })
        .await;
        release.release();
        let receipt = join(rejoiner).await.expect("the rejoiner is served");
        runtime.retire_entry(&receipt).await.expect("retire");
        eventually(&runtime, "baseline restored", |snapshot| {
            is_baseline(snapshot, 8, 2)
        })
        .await;
    }
    let receipt = runtime
        .ensure_open(fixture.binding())
        .await
        .expect("a later opening succeeds");
    runtime.retire_entry(&receipt).await.expect("retire");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_r1_02_global_admission_is_reserved_before_ingress() {
    let mut fixture = BindingFixture::create("rto-r1-02");
    let first_binding = fixture.binding();
    opened_layout(&fixture, &first_binding);
    let second = stage_second_account(&mut fixture, "rto-r1-02-second");
    layout_for(&fixture, &second.binding, &second.owner);
    let gate = WorkerGate::before_open();
    // Two repositories times two operations: a global budget of four.
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(config(2, 1, 2, five_seconds()), &gate),
    ));
    let release = gate.release_guard();
    let mut tasks = Vec::new();
    for _ in 0..2 {
        let binding = fixture.binding();
        let runtime = runtime.clone();
        tasks.push(tokio::spawn(
            async move { runtime.ensure_open(binding).await },
        ));
    }
    for _ in 0..2 {
        let binding = resolve_active(&fixture, &second.secret);
        let runtime = runtime.clone();
        tasks.push(tokio::spawn(
            async move { runtime.ensure_open(binding).await },
        ));
    }
    eventually(&runtime, "global budget is saturated", |snapshot| {
        snapshot.admitted_waiters == 4
    })
    .await;
    assert_eq!(runtime.in_flight_reservations(), 4);

    // A fifth request is rejected at the reservation, before ingress.
    let overflow = fixture.binding();
    let error = runtime
        .ensure_open(overflow)
        .await
        .expect_err("the global budget is full");
    assert_eq!(error, RepositoryRuntimeError::CapacityExceeded);
    assert_eq!(
        runtime.in_flight_reservations(),
        4,
        "the rejected request entered nothing"
    );
    assert_eq!(
        runtime.snapshot().await.expect("snapshot").admitted_waiters,
        4
    );

    // Cancellation releases a slot once the supervisor prunes the waiter.
    let cancelled = tasks.remove(0);
    cancelled.abort();
    let _ = tokio::time::timeout(JOIN_LIMIT, cancelled).await;
    let _ = runtime.snapshot().await.expect("snapshot");
    eventually(&runtime, "one slot returns", |snapshot| {
        snapshot.admitted_waiters == 3
    })
    .await;
    assert_eq!(runtime.in_flight_reservations(), 3);

    release.release();
    for task in tasks {
        let _ = join(task).await;
    }
    eventually(&runtime, "all callers settled", |snapshot| {
        snapshot.admitted_waiters == 0
    })
    .await;
    assert_eq!(runtime.in_flight_reservations(), 0);
    drop(runtime);
    let relocked = crate::repository::writer_lock::acquire_repository_writer_lock(
        &fixture.binding(),
        fixture.deployment(),
    )
    .expect("teardown released every writer lock");
    drop(relocked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_r1_05_stale_revalidation_completion_does_not_satisfy_a_later_batch() {
    let fixture = BindingFixture::create("rto-r1-05");
    let binding = fixture.binding();
    let (root, record) = opened_layout(&fixture, &binding);
    let gate = WorkerGate::after_revalidate();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();

    let initial = runtime
        .ensure_open(fixture.binding())
        .await
        .expect("initial entry");

    // First revalidation batch runs its check and pauses before delivery.
    let first = tokio::spawn({
        let runtime = runtime.clone();
        let binding = fixture.binding();
        async move { runtime.ensure_open(binding).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));

    // The physical association changes while that completion is delayed.
    let database = database_path(&root);
    std::fs::rename(&database, database.with_extension("old")).expect("move database");
    write_v2_database(&database, &record);

    // A later batch joins the same entry.
    let second = tokio::spawn({
        let runtime = runtime.clone();
        let binding = fixture.binding();
        async move { runtime.ensure_open(binding).await }
    });
    eventually(&runtime, "later batch admitted", |snapshot| {
        snapshot.admitted_waiters == 2
    })
    .await;

    release.release();
    // The delayed completion satisfies only the batch it covered.
    let first_receipt = join(first).await.expect("first batch served");
    assert_eq!(first_receipt.generation, initial.generation);
    // The later batch forces a fresh check, which detects the change.
    let second_error = join(second)
        .await
        .expect_err("the later batch must not inherit a stale success");
    assert_eq!(second_error, RepositoryRuntimeError::VerificationFailed);
    eventually(&runtime, "invalid entry retired", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_r1_05b_full_command_channel_retries_both_commands() {
    let fixture = BindingFixture::create("rto-r1-05b");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let gate = WorkerGate::before_command();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();

    let initial = runtime
        .ensure_open(fixture.binding())
        .await
        .expect("initial entry");
    tokio::task::block_in_place(|| gate.wait_entered(1));

    // One revalidation fills the one-slot command channel; retirement is
    // queued behind it and must be retried, never dropped.
    let later = tokio::spawn({
        let runtime = runtime.clone();
        let binding = fixture.binding();
        async move { runtime.ensure_open(binding).await }
    });
    eventually(&runtime, "later caller admitted", |snapshot| {
        snapshot.admitted_waiters == 1
    })
    .await;
    runtime.retire_entry(&initial).await.expect("retire");
    let drained = runtime.snapshot().await.expect("snapshot");
    assert_eq!(drained.draining, 1, "retirement is pending delivery");

    release.release();
    let later_result = join(later).await;
    assert!(
        later_result.is_err(),
        "a retired entry cannot return a success"
    );
    eventually(&runtime, "baseline after delivery", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
    assert_eq!(
        gate.commands_processed(),
        3,
        "open, revalidate and retire were all delivered"
    );
    let relocked = crate::repository::writer_lock::acquire_repository_writer_lock(
        &fixture.binding(),
        fixture.deployment(),
    )
    .expect("the writer lock was released");
    drop(relocked);
    runtime
        .ensure_open(fixture.binding())
        .await
        .expect("recovery opening");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_r1_05c_disconnected_command_channel_is_an_explicit_failure() {
    let fixture = BindingFixture::create("rto-r1-05c");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let gate = WorkerGate::before_command();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(RepositoryRuntimeConfig::mvp_defaults(), &gate),
    ));
    let release = gate.release_guard();

    let initial = runtime
        .ensure_open(fixture.binding())
        .await
        .expect("initial entry");
    tokio::task::block_in_place(|| gate.wait_entered(1));

    let later = tokio::spawn({
        let runtime = runtime.clone();
        let binding = fixture.binding();
        async move { runtime.ensure_open(binding).await }
    });
    eventually(&runtime, "later caller admitted", |snapshot| {
        snapshot.admitted_waiters == 1
    })
    .await;
    runtime.retire_entry(&initial).await.expect("retire");

    // The worker exits without an event while commands are still queued. The
    // supervisor must reconcile the disconnected channel explicitly.
    gate.request_silent_exit();
    release.release();
    let _ = runtime.snapshot().await.expect("snapshot");

    // The caller waiting on the retired entry is settled by the retirement,
    // and the silently dead worker is still reaped without any worker event.
    let later_error = join(later)
        .await
        .expect_err("the retired entry cannot return a success");
    assert_eq!(later_error, RepositoryRuntimeError::RepositoryBusy);
    eventually(&runtime, "baseline after worker death", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
    assert_eq!(
        gate.commands_processed(),
        1,
        "the worker exited before reading the queued commands"
    );
    let relocked = crate::repository::writer_lock::acquire_repository_writer_lock(
        &fixture.binding(),
        fixture.deployment(),
    )
    .expect("the writer lock was released");
    drop(relocked);
    runtime
        .ensure_open(fixture.binding())
        .await
        .expect("recovery opening");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rto_r1_03_absolute_deadline_never_returns_late_success() {
    let fixture = BindingFixture::create("rto-r1-03");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let gate = WorkerGate::after_open();
    let runtime = Arc::new(runtime_with(
        fixture.deployment(),
        gated(config(8, 2, 8, Duration::from_millis(150)), &gate),
    ));
    let release = gate.release_guard();
    let caller = tokio::spawn({
        let runtime = runtime.clone();
        let binding = fixture.binding();
        async move { runtime.ensure_open(binding).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));

    // Continuous event traffic past the deadline. Physical capacity stays
    // charged until the worker actually ends.
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(400) {
        let snapshot = runtime.snapshot().await.expect("snapshot");
        assert_eq!(snapshot.available_opening_slots, 1, "capacity is charged");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    release.release();
    let error = join(caller).await.expect_err("the deadline expired");
    assert_eq!(error, RepositoryRuntimeError::AdmissionTimeout);
    eventually(&runtime, "worker retired after expiry", |snapshot| {
        is_baseline(snapshot, 8, 2)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn managed_two_users_isolate_failure_and_progress() {
    use crate::repository::{
        PersonalRepositoryService, PersonalRepositoryStatus, RepositoryAccessError,
    };
    let mut fixture = BindingFixture::create("managed-users");
    let binding = fixture.binding();
    let first = SessionSecret::from_presented(fixture.session_secret()).unwrap();
    opened_layout(&fixture, &binding);
    let second = stage_second_account(&mut fixture, "managed-users");
    let root = layout_for(&fixture, &second.binding, &second.owner);
    let gate = WorkerGate::after_revalidate();
    let service = Arc::new(
        PersonalRepositoryService::new(
            fixture.deployment().clone(),
            Arc::new(fixture.take_authority()),
        )
        .unwrap()
        .with_worker_gate(gate.clone()),
    );
    let release = gate.release_guard();
    assert_eq!(
        service.inspect_personal_repository(&first).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    let task = tokio::spawn({
        let service = service.clone();
        let first = first.clone();
        async move { service.inspect_personal_repository(&first).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    // B can open while A is paused on its own worker.
    assert_eq!(
        service.inspect_personal_repository(&second.secret).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
    release.release();
    assert_eq!(join(task).await, Ok(PersonalRepositoryStatus::Ready));
    rusqlite::Connection::open(database_path(&root))
        .unwrap()
        .execute_batch("PRAGMA user_version=99")
        .unwrap();
    assert_eq!(
        service.inspect_personal_repository(&second.secret).await,
        Err(RepositoryAccessError::VerificationFailed)
    );
    assert_eq!(
        service.inspect_personal_repository(&first).await,
        Ok(PersonalRepositoryStatus::Ready)
    );
}

#[tokio::test]
async fn lifecycle_idle_timer_releases_resources_without_registry_traffic() {
    use crate::repository::writer_lock::acquire_repository_writer_lock;
    let fixture = BindingFixture::create("idle-timer");
    let binding = fixture.binding();
    let (root, _) = opened_layout(&fixture, &binding);
    let mut settings = config(1, 1, 1, five_seconds());
    settings.idle_timeout = Duration::from_millis(150);
    let runtime = runtime_with(fixture.deployment(), settings);
    let first = runtime.ensure_open(fixture.binding()).await.unwrap();
    assert!(acquire_repository_writer_lock(&binding, fixture.deployment()).is_err());
    // Probe only the external lock, never waking the supervisor.
    tokio::time::timeout(JOIN_LIMIT, async {
        loop {
            if let Ok(lock) = acquire_repository_writer_lock(&binding, fixture.deployment()) {
                drop(lock);
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("idle supervisor woke itself");
    #[cfg(target_os = "linux")]
    assert_eq!(open_descriptors(&database_path(&root)), 0);
    eventually(&runtime, "reaped idle entry", |s| is_baseline(s, 1, 1)).await;
    let second = runtime.ensure_open(fixture.binding()).await.unwrap();
    assert_ne!(first.generation, second.generation);
    assert!(runtime.shutdown().await);
    assert!(matches!(
        runtime.ensure_open(fixture.binding()).await,
        Err(RepositoryRuntimeError::RuntimeStopping)
    ));
    drop(runtime);
    let restarted = runtime_with(fixture.deployment(), config(1, 1, 1, five_seconds()));
    restarted
        .ensure_open(fixture.binding())
        .await
        .expect("restart");
    assert!(restarted.shutdown().await);
}

#[tokio::test]
async fn lifecycle_admitted_caller_protects_idle_entry_until_release() {
    let fixture = BindingFixture::create("idle-admitted");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let mut settings = config(1, 1, 1, five_seconds());
    settings.idle_timeout = Duration::from_millis(100);
    let runtime = runtime_with(fixture.deployment(), settings);
    let first = runtime.ensure_open(fixture.binding()).await.unwrap();
    let admitted = runtime.admit(binding.repository_id()).unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(runtime.snapshot().await.unwrap().ready, 1);
    let second = runtime.ensure_open(fixture.binding()).await.unwrap();
    assert_eq!(first.generation, second.generation);
    drop(admitted);
    eventually(&runtime, "idle after release", |s| is_baseline(s, 1, 1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_shutdown_drains_active_and_queued_service_calls() {
    use crate::repository::writer_lock::acquire_repository_writer_lock;
    use crate::repository::{
        PersonalRepositoryService, PersonalRepositoryStatus, RepositoryAccessError,
    };
    let mut fixture = BindingFixture::create("shutdown-drain");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = SessionSecret::from_presented(fixture.session_secret()).unwrap();
    let gate = WorkerGate::after_open();
    let release = gate.release_guard();
    let mut settings = gated(config(1, 1, 8, five_seconds()), &gate);
    settings.idle_timeout = Duration::from_millis(100);
    let service = Arc::new(
        PersonalRepositoryService::new(
            fixture.deployment().clone(),
            Arc::new(fixture.take_authority()),
        )
        .unwrap()
        .with_runtime_config(settings),
    );
    let start = || {
        let service = service.clone();
        let session = session.clone();
        tokio::spawn(async move { service.inspect_personal_repository(&session).await })
    };
    let active = start();
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let queued = start();
    tokio::time::timeout(JOIN_LIMIT, async {
        while service.available_permits() != 62 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let stop = service.shutdown();
    tokio::pin!(stop);
    assert!(tokio::time::timeout(Duration::from_millis(220), &mut stop)
        .await
        .is_err());
    assert_eq!(
        service.inspect_personal_repository(&session).await,
        Err(RepositoryAccessError::ExecutionUnavailable)
    );
    assert!(acquire_repository_writer_lock(&binding, fixture.deployment()).is_err());
    release.release();
    assert_eq!(join(active).await, Ok(PersonalRepositoryStatus::Ready));
    assert_eq!(join(queued).await, Ok(PersonalRepositoryStatus::Ready));
    assert!(stop.await);
    assert!(service.shutdown().await);
    assert!(acquire_repository_writer_lock(&binding, fixture.deployment()).is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lifecycle_timeout_keeps_cancelled_worker_owned_and_cleanup_continues() {
    use crate::repository::writer_lock::acquire_repository_writer_lock;
    use crate::repository::PersonalRepositoryService;
    let mut fixture = BindingFixture::create("shutdown-timeout");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let session = SessionSecret::from_presented(fixture.session_secret()).unwrap();
    let gate = WorkerGate::after_open();
    let release = gate.release_guard();
    let mut settings = gated(config(1, 1, 8, five_seconds()), &gate);
    settings.shutdown_timeout = Duration::from_millis(200);
    let service = Arc::new(
        PersonalRepositoryService::new(
            fixture.deployment().clone(),
            Arc::new(fixture.take_authority()),
        )
        .unwrap()
        .with_runtime_config(settings),
    );
    let task = tokio::spawn({
        let service = service.clone();
        async move { service.inspect_personal_repository(&session).await }
    });
    tokio::task::block_in_place(|| gate.wait_entered(1));
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!service.shutdown().await);
    assert!(
        !tokio::time::timeout(Duration::from_millis(100), service.shutdown())
            .await
            .expect("no renewed deadline")
    );
    assert!(acquire_repository_writer_lock(&binding, fixture.deployment()).is_err());
    assert_eq!(service.available_permits(), 63);
    release.release();
    tokio::time::timeout(JOIN_LIMIT, async {
        while !service.shutdown().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("cleanup continued");
    assert_eq!(service.available_permits(), 64);
    assert!(acquire_repository_writer_lock(&binding, fixture.deployment()).is_ok());
}

/// 2C-3: three sessions in one deployment. A revoked queued caller cannot
/// inherit a live sibling session's authorization or disturb another owner.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closure_queued_revocation_isolated_across_users_and_restart() {
    use crate::repository::tests::tree_inventory;
    use crate::repository::{
        PersonalRepositoryService, PersonalRepositoryStatus::Ready,
        RepositoryAccessError::AuthenticationRequired,
    };
    let mut f = BindingFixture::create("closure-sessions");
    let first = SessionSecret::from_presented(f.session_secret()).unwrap();
    let (root, _) = opened_layout(&f, &f.binding());
    let other = stage_second_account(&mut f, "closure-sessions");
    let other_root = layout_for(&f, &other.binding, &other.owner);
    let inventories = || (tree_inventory(&root), tree_inventory(&other_root));
    let before = inventories();
    let auth = Arc::new(f.take_authority());
    let login = auth
        .login(
            "ada@example.test",
            "correct horse battery staple",
            None,
            AUDIENCE,
        )
        .unwrap();
    let queued_secret = SessionSecret::from_presented(login.secret().expose_secret()).unwrap();
    let make_service =
        || PersonalRepositoryService::new(f.deployment().clone(), auth.clone()).unwrap();
    let gate = WorkerGate::after_revalidate();
    let service = Arc::new(make_service().with_worker_gate(gate.clone()));
    let release = gate.release_guard();
    assert_eq!(service.inspect_personal_repository(&first).await, Ok(Ready));
    let inspect = |session: SessionSecret| {
        let service = service.clone();
        tokio::spawn(async move { service.inspect_personal_repository(&session).await })
    };
    let running = inspect(first.clone());
    tokio::task::block_in_place(|| gate.wait_entered(1));
    let queued = inspect(queued_secret.clone());
    tokio::time::timeout(five_seconds(), async {
        while service.metrics().await.unwrap().admitted_inspections != 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("both sessions admitted");
    auth.logout(queued_secret.expose_secret()).unwrap();
    assert_eq!(
        service.inspect_personal_repository(&other.secret).await,
        Ok(Ready)
    );
    let counts = service.metrics().await.unwrap();
    assert_eq!(
        (
            counts.active_workers,
            counts.ready,
            counts.admitted_inspections
        ),
        (2, 2, 2)
    );
    release.release();
    assert_eq!(join(running).await, Ok(Ready));
    assert_eq!(join(queued).await, Err(AuthenticationRequired));
    assert!(service.shutdown().await);
    drop(service);
    let restarted = make_service();
    assert_eq!(
        restarted.inspect_personal_repository(&queued_secret).await,
        Err(AuthenticationRequired)
    );
    assert_eq!(restarted.metrics().await.unwrap().active_workers, 0);
    for session in [&first, &other.secret] {
        assert_eq!(
            restarted.inspect_personal_repository(session).await,
            Ok(Ready)
        );
    }
    assert!(restarted.shutdown().await);
    assert_eq!(inventories(), before, "repository inventories changed");
}

/// A genuine binding for B points to B's own layout, but its database
/// claims A's owner identity. Neither a warm A nor a fresh service may
/// authorize this mismatch. Do not repair or provision the database.
#[tokio::test]
async fn closure_cross_owner_identity_fails_closed_and_preserves_both_repositories() {
    use crate::repository::tests::tree_inventory;
    use crate::repository::{
        PersonalRepositoryService, PersonalRepositoryStatus::Ready,
        RepositoryAccessError::VerificationFailed,
    };
    let mut f = BindingFixture::create("closure-owners");
    let first = SessionSecret::from_presented(f.session_secret()).unwrap();
    let (root, _) = opened_layout(&f, &f.binding());
    let second = stage_second_account(&mut f, "closure-owners");
    let other_root = layout_for(&f, &second.binding, f.user_id());
    let before = (tree_inventory(&root), tree_inventory(&other_root));
    let auth = Arc::new(f.take_authority());
    for warm in [true, false] {
        let service = PersonalRepositoryService::new(f.deployment().clone(), auth.clone()).unwrap();
        if warm {
            assert_eq!(service.inspect_personal_repository(&first).await, Ok(Ready));
        }
        assert_eq!(
            service.inspect_personal_repository(&second.secret).await,
            Err(VerificationFailed)
        );
        assert_eq!(service.inspect_personal_repository(&first).await, Ok(Ready));
        assert_eq!(service.metrics().await.unwrap().ready, 1);
        assert!(service.shutdown().await);
    }
    assert_eq!((tree_inventory(&root), tree_inventory(&other_root)), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn setup_two_users_can_only_create_their_own_repository() {
    use crate::repository::{PersonalRepositoryService, PersonalRepositoryStatus::Ready};
    let mut fixture = BindingFixture::create("setup-two-users");
    fixture.with_connection(|db| {
        db.execute("DELETE FROM repositories", []).unwrap();
    });
    let first = SessionSecret::from_presented(fixture.session_secret()).unwrap();
    let (owner, second) = stage_second_user(&mut fixture, "setup-two-users", false);
    let authority = Arc::new(fixture.take_authority());
    let service =
        PersonalRepositoryService::new(fixture.deployment().clone(), authority.clone()).unwrap();
    let (a, b) = tokio::join!(
        service.provision_personal_repository(&first),
        service.provision_personal_repository(&second)
    );
    assert_eq!(a, Ok(Ready));
    assert_eq!(b, Ok(Ready));
    let mut ids = Vec::new();
    for (session, expected) in [(&first, fixture.user_id()), (&second, owner.as_str())] {
        let PersonalRepositoryResolution::Active(binding) = authority
            .resolve_personal_repository_async(session.expose_secret(), AUDIENCE)
            .await
            .unwrap()
        else {
            panic!("missing active repository")
        };
        assert_eq!(binding.owner_user_id(), expected);
        ids.push(binding.repository_id().to_owned());
    }
    assert_ne!(ids[0], ids[1]);
    assert!(service.shutdown().await);
}

#[tokio::test]
async fn evidence_two_owners_and_revocation() {
    use crate::repository::PersonalRepositoryService;
    use ma_identity::approval_store::*;
    let mut f = BindingFixture::create("approval-two");
    let b = f.binding();
    layout_for(&f, &b, f.user_id());
    let first = SessionSecret::from_presented(f.session_secret()).unwrap();
    let second = stage_second_account(&mut f, "approval-other");
    layout_for(&f, &second.binding, &second.owner);
    let auth = Arc::new(f.take_authority());
    let s = PersonalRepositoryService::new(f.deployment().clone(), auth.clone()).unwrap();
    let c = Candidate::new("p", 1, "m", vec![5], Choice::Approve).unwrap();
    let Outcome::Presented(prompt) = s
        .approval(&first, Command::Present(c.clone()))
        .await
        .unwrap()
    else {
        panic!()
    };
    s.approval(&second.secret, Command::Present(c))
        .await
        .unwrap();
    let cmd = Command::Decide {
        prompt,
        request: "other".into(),
    };
    assert!(matches!(
        s.approval(&second.secret, cmd.clone()).await,
        Err(Failure::Stale)
    ));
    auth.logout(first.expose_secret()).unwrap();
    assert!(matches!(
        s.approval(&first, cmd).await,
        Err(Failure::Unauthorized)
    ));
}
