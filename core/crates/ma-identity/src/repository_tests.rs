//! Runtime tests for trusted personal repository resolution (MA-IMP-05A-1B).
//!
//! Every fixture is an isolated temporary deployment with a synthetic
//! password. Persisted rows are edited only while the authority is closed, so
//! a single writer owns the accounts database at any time.

use ma_accounts::ACCOUNTS_DB_FILENAME;
use rusqlite::{params, Connection};

use crate::test_support::TestRoot;
use crate::{
    BootstrapRequest, DeploymentRoot, PasswordAuthority, PersonalRepositoryResolution,
    RepositoryAuthorizationError, VerifiedRepositoryBinding,
};

const PASS: &str = "correct horse battery staple";
const AUDIENCE: &str = "memory-atlas";
const CREATED: &str = "2026-01-01T00:00:00Z";
const ACTIVATED: &str = "2026-01-02T00:00:00Z";
const REPOSITORY_ID: &str = "0198d3a2-4b5c-7000-8000-000000000001";

/// One isolated deployment with one bootstrapped account and one session.
struct Fixture {
    /// Declared before the root so it is dropped while the directory exists.
    authority: Option<PasswordAuthority>,
    deployment: DeploymentRoot,
    root: TestRoot,
    user_id: String,
    principal_id: String,
    session_secret: String,
}

impl Fixture {
    fn create(tag: &str) -> Self {
        Self::create_with_audience(tag, AUDIENCE)
    }

    fn create_with_audience(tag: &str, audience: &str) -> Self {
        let root = TestRoot::create(tag);
        let deployment = DeploymentRoot::for_test_with_audience(root.path(), audience);
        let authority = PasswordAuthority::initialize(&deployment).expect("initialize authority");
        let bootstrap = authority
            .bootstrap_first_account(&BootstrapRequest::new(
                "Ada Lovelace",
                "ada@example.test",
                PASS,
                None,
            ))
            .expect("bootstrap");
        let issued = authority
            .login("ada@example.test", PASS, None, audience)
            .expect("login");
        Self {
            user_id: bootstrap.user_id().to_owned(),
            principal_id: issued
                .context()
                .principal()
                .principal_id()
                .as_str()
                .to_owned(),
            session_secret: issued.secret().expose_secret().to_owned(),
            authority: Some(authority),
            deployment,
            root,
        }
    }

    fn authority(&self) -> &PasswordAuthority {
        self.authority.as_ref().expect("authority is open")
    }

    /// Edits persisted rows with the authority closed, then reopens it.
    fn with_connection<T>(&mut self, edit: impl FnOnce(&Connection) -> T) -> T {
        drop(self.authority.take());
        let connection = Connection::open(self.root.path().join(ACCOUNTS_DB_FILENAME))
            .expect("raw accounts connection");
        let outcome = edit(&connection);
        drop(connection);
        self.authority = Some(PasswordAuthority::open(&self.deployment).expect("reopen authority"));
        outcome
    }

    /// Replaces one owner's registry rows with the supplied row.
    fn seed(&mut self, owner: &str, seed: &RepositorySeed) {
        self.seed_with(owner, seed, false);
    }

    /// Inserts a registry row with the schema CHECK constraints bypassed.
    ///
    /// Fixture corruption only: it simulates a damaged database that the
    /// production writer could never create.
    fn seed_corrupted(&mut self, owner: &str, seed: &RepositorySeed) {
        self.seed_with(owner, seed, true);
    }

    fn seed_with(&mut self, owner: &str, seed: &RepositorySeed, corrupt: bool) {
        self.with_connection(|connection| {
            if corrupt {
                connection
                    .execute_batch("PRAGMA ignore_check_constraints = ON;")
                    .expect("relax check constraints");
            }
            connection
                .execute(
                    "DELETE FROM repositories WHERE owner_id = ?1",
                    params![owner],
                )
                .expect("clear repository rows");
            connection
                .execute(
                    "INSERT INTO repositories(repository_id, kind, owner_id, root_ref, database_ref, provisioning_state, created_at, activated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        seed.repository_id,
                        seed.kind,
                        owner,
                        seed.root_ref,
                        seed.database_ref,
                        seed.provisioning_state,
                        seed.created_at,
                        seed.activated_at,
                    ],
                )
                .expect("insert repository row");
        });
    }

    async fn resolve(
        &self,
        audience: &str,
    ) -> Result<PersonalRepositoryResolution, RepositoryAuthorizationError> {
        self.authority()
            .resolve_personal_repository_async(&self.session_secret, audience)
            .await
    }
}

/// Registry values inserted by a test, with defaults derived from the id.
struct RepositorySeed {
    repository_id: String,
    kind: String,
    root_ref: String,
    database_ref: String,
    provisioning_state: String,
    created_at: String,
    activated_at: Option<String>,
}

impl RepositorySeed {
    fn active(repository_id: &str) -> Self {
        let root_ref = format!("repositories/{repository_id}");
        let database_ref = format!("{root_ref}/.state/repository.sqlite3");
        Self {
            repository_id: repository_id.to_owned(),
            kind: "user".to_owned(),
            root_ref,
            database_ref,
            provisioning_state: "active".to_owned(),
            created_at: CREATED.to_owned(),
            activated_at: Some(ACTIVATED.to_owned()),
        }
    }

    fn provisioning(repository_id: &str) -> Self {
        Self {
            provisioning_state: "provisioning".to_owned(),
            activated_at: None,
            ..Self::active(repository_id)
        }
    }

    fn failed(repository_id: &str) -> Self {
        Self {
            provisioning_state: "failed".to_owned(),
            activated_at: None,
            ..Self::active(repository_id)
        }
    }

    fn with_timestamps(mut self, created_at: &str, activated_at: Option<&str>) -> Self {
        self.created_at = created_at.to_owned();
        self.activated_at = activated_at.map(str::to_owned);
        self
    }
}

fn active_binding(resolution: PersonalRepositoryResolution) -> VerifiedRepositoryBinding {
    match resolution {
        PersonalRepositoryResolution::Active(binding) => binding,
        other => panic!("expected an active binding, got {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a11_valid_session_resolves_the_owner_active_repository() {
    let mut fixture = Fixture::create("a11");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    let binding = active_binding(fixture.resolve(AUDIENCE).await.expect("resolution"));
    assert_eq!(binding.repository_id(), REPOSITORY_ID);
    assert_eq!(binding.owner_user_id(), owner.as_str());
    assert_eq!(binding.owner_principal_id(), fixture.principal_id.as_str());
    assert_eq!(binding.repository_kind(), "user");
    assert_eq!(binding.root_ref(), format!("repositories/{REPOSITORY_ID}"));
    assert_eq!(
        binding.database_ref(),
        format!("repositories/{REPOSITORY_ID}/.state/repository.sqlite3")
    );
    assert!(binding.is_bound_to_deployment(fixture.authority().data_root()));
    let unrelated = TestRoot::create("a11-unrelated");
    assert!(!binding.is_bound_to_deployment(unrelated.path()));
}

#[tokio::test(flavor = "current_thread")]
async fn a12_no_registry_row_is_not_provisioned() {
    let fixture = Fixture::create("a12");
    let resolution = fixture.resolve(AUDIENCE).await.expect("resolution");
    assert!(matches!(
        resolution,
        PersonalRepositoryResolution::NotProvisioned
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn a13_provisioning_registry_row_is_provisioning() {
    let mut fixture = Fixture::create("a13");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::provisioning(REPOSITORY_ID));
    let resolution = fixture.resolve(AUDIENCE).await.expect("resolution");
    assert!(matches!(
        resolution,
        PersonalRepositoryResolution::Provisioning
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn a14_failed_registry_row_is_failed() {
    let mut fixture = Fixture::create("a14");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::failed(REPOSITORY_ID));
    let resolution = fixture.resolve(AUDIENCE).await.expect("resolution");
    assert!(matches!(resolution, PersonalRepositoryResolution::Failed));
}

#[tokio::test(flavor = "current_thread")]
async fn a15_another_owners_repository_is_not_the_callers() {
    let mut fixture = Fixture::create("a15");
    fixture.seed(
        "other-owner",
        &RepositorySeed::active("0198d3a2-4b5c-7000-8000-000000000002"),
    );
    let resolution = fixture.resolve(AUDIENCE).await.expect("resolution");
    assert!(
        matches!(resolution, PersonalRepositoryResolution::NotProvisioned),
        "another owner's repository must not resolve for the caller"
    );
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    let binding = active_binding(fixture.resolve(AUDIENCE).await.expect("resolution"));
    assert_eq!(binding.repository_id(), REPOSITORY_ID);
    assert_eq!(binding.owner_user_id(), owner.as_str());
}

#[tokio::test(flavor = "current_thread")]
async fn a16_disabled_account_is_rejected() {
    let mut fixture = Fixture::create("a16");
    fixture.with_connection(|connection| {
        connection
            .execute("UPDATE users SET status = 'disabled'", [])
            .expect("disable account");
    });
    let error = fixture
        .resolve(AUDIENCE)
        .await
        .expect_err("a disabled account must fail");
    assert_eq!(error, RepositoryAuthorizationError::AuthenticationFailed);
}

#[tokio::test(flavor = "current_thread")]
async fn a17_unusable_sessions_are_rejected() {
    let fixture = Fixture::create("a17-invalid");
    let unknown = "0".repeat(64);
    let error = fixture
        .authority()
        .resolve_personal_repository_async(&unknown, AUDIENCE)
        .await
        .expect_err("an unknown secret must fail");
    assert_eq!(error, RepositoryAuthorizationError::AuthenticationFailed);

    let fixture = Fixture::create("a17-revoked");
    fixture
        .authority()
        .logout(&fixture.session_secret)
        .expect("logout");
    let error = fixture
        .resolve(AUDIENCE)
        .await
        .expect_err("a revoked session must fail");
    assert_eq!(error, RepositoryAuthorizationError::AuthenticationFailed);

    let mut fixture = Fixture::create("a17-expired");
    fixture.with_connection(|connection| {
        connection
            .execute(
                "UPDATE user_sessions \
                 SET expires_at = created_at, idle_expires_at = created_at, last_used_at = created_at",
                [],
            )
            .expect("expire session");
    });
    let error = fixture
        .resolve(AUDIENCE)
        .await
        .expect_err("an expired session must fail");
    assert_eq!(error, RepositoryAuthorizationError::AuthenticationFailed);
}

#[tokio::test(flavor = "current_thread")]
async fn a18_unsupported_active_context_is_rejected_then_cleared() {
    let mut fixture = Fixture::create("a18");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    fixture.with_connection(|connection| {
        connection
            .execute(
                "INSERT INTO organizations(org_id, name, slug, status, visibility_policy, created_by_user_id, created_at, updated_at) \
                 VALUES ('org-1', 'Org One', 'org-one', 'active', 'member_all', ?1, ?2, ?2)",
                params![owner, CREATED],
            )
            .expect("insert organization");
        connection
            .execute("UPDATE user_sessions SET active_org_id = 'org-1'", [])
            .expect("attach organization context");
    });
    let error = fixture
        .resolve(AUDIENCE)
        .await
        .expect_err("organization context is unsupported");
    assert_eq!(
        error,
        RepositoryAuthorizationError::UnsupportedActiveContext
    );
    fixture.with_connection(|connection| {
        connection
            .execute("UPDATE user_sessions SET active_org_id = NULL", [])
            .expect("clear organization context");
    });
    let binding = active_binding(fixture.resolve(AUDIENCE).await.expect("resolution"));
    assert_eq!(binding.repository_id(), REPOSITORY_ID);
    let organizations: i64 = fixture.with_connection(|connection| {
        connection
            .query_row("SELECT count(*) FROM organizations", [], |row| row.get(0))
            .expect("count organizations")
    });
    assert_eq!(
        organizations, 1,
        "the unrelated organization row is preserved"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a19_inconsistent_registry_rows_are_rejected() {
    let mut fixture = Fixture::create("a19");
    let owner = fixture.user_id.clone();

    let mut wrong_root = RepositorySeed::active(REPOSITORY_ID);
    wrong_root.root_ref = "repositories/other".to_owned();
    wrong_root.database_ref = "repositories/other/.state/repository.sqlite3".to_owned();
    let mut wrong_database = RepositorySeed::active(REPOSITORY_ID);
    wrong_database.database_ref = format!("repositories/{REPOSITORY_ID}/.state/other.sqlite3");

    let cases = [
        ("non-uuid", RepositorySeed::active("not-a-uuid")),
        (
            "uppercase",
            RepositorySeed::active("0198D3A2-4B5C-7000-8000-000000000001"),
        ),
        (
            "version-4",
            RepositorySeed::active("0198d3a2-4b5c-4000-8000-000000000001"),
        ),
        ("wrong root", wrong_root),
        ("wrong database", wrong_database),
    ];
    for (label, seed) in cases {
        fixture.seed(&owner, &seed);
        let error = fixture.resolve(AUDIENCE).await.expect_err(label);
        assert_eq!(
            error,
            RepositoryAuthorizationError::InvalidRegistry,
            "{label}"
        );
    }

    // The accounts schema itself rejects traversal and NUL reference pairs.
    fixture.with_connection(|connection| {
        for (id, root_ref, database_ref) in [
            (
                "repo-traversal",
                "repositories/../escape",
                "repositories/../escape/.state/repository.sqlite3",
            ),
            (
                "repo-nul",
                "repositories/a\u{0}b",
                "repositories/a\u{0}b/.state/repository.sqlite3",
            ),
        ] {
            let outcome = connection.execute(
                "INSERT INTO repositories(repository_id, kind, owner_id, root_ref, database_ref, provisioning_state, created_at, activated_at) \
                 VALUES (?1, 'user', 'schema-owner', ?2, ?3, 'provisioning', ?4, NULL)",
                params![id, root_ref, database_ref, CREATED],
            );
            assert!(outcome.is_err(), "{id} must be rejected by the schema");
        }
    });
}

#[tokio::test(flavor = "current_thread")]
async fn a20_locked_accounts_database_is_unavailable() {
    let fixture = Fixture::create("a20");
    let connection = Connection::open(fixture.root.path().join(ACCOUNTS_DB_FILENAME))
        .expect("raw accounts connection");
    connection
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold write transaction");
    let error = fixture
        .resolve(AUDIENCE)
        .await
        .expect_err("a locked accounts database must fail");
    assert_eq!(error, RepositoryAuthorizationError::AccountsUnavailable);
    connection.execute_batch("ROLLBACK;").expect("rollback");
}

#[tokio::test(flavor = "current_thread")]
async fn wrong_audience_is_rejected() {
    let fixture = Fixture::create("audience");
    let long = "a".repeat(129);
    for audience in ["", long.as_str(), "m\u{e9}mory"] {
        let error = fixture
            .resolve(audience)
            .await
            .expect_err("an invalid audience must fail");
        assert_eq!(error, RepositoryAuthorizationError::InvalidAudience);
    }
}

#[tokio::test(flavor = "current_thread")]
async fn binding_and_errors_never_render_the_session_secret() {
    let mut fixture = Fixture::create("redaction");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    let secret = fixture.session_secret.clone();
    let binding = active_binding(fixture.resolve(AUDIENCE).await.expect("resolution"));
    let rendered = format!("{binding:?} {binding:#?}");
    assert!(
        !rendered.contains(&secret),
        "the binding must not render the session secret"
    );
    assert!(
        !rendered.contains(&fixture.root.path().display().to_string()),
        "the binding must not render the deployment path"
    );
    assert!(rendered.contains("deployment: \"<bound>\""));
    for error in [
        RepositoryAuthorizationError::AuthenticationFailed,
        RepositoryAuthorizationError::UnsupportedActiveContext,
        RepositoryAuthorizationError::InvalidAudience,
        RepositoryAuthorizationError::UnexpectedAudience,
        RepositoryAuthorizationError::AccountsUnavailable,
        RepositoryAuthorizationError::InvalidRegistry,
        RepositoryAuthorizationError::InvalidBinding,
        RepositoryAuthorizationError::AuthorityUnavailable,
    ] {
        assert!(!format!("{error:?}").contains(&secret));
        assert!(!format!("{error}").contains(&secret));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn r1_01_unexpected_audience_is_rejected() {
    let mut fixture = Fixture::create("r1-01-unexpected");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    let error = fixture
        .resolve("other-service")
        .await
        .expect_err("an audience the deployment did not configure must fail");
    assert_eq!(error, RepositoryAuthorizationError::UnexpectedAudience);
    // The same session resolves once the trusted configured value is used,
    // so the caller cannot substitute its own audience for the check.
    let binding = active_binding(
        fixture
            .resolve(AUDIENCE)
            .await
            .expect("the configured audience resolves"),
    );
    assert_eq!(binding.repository_id(), REPOSITORY_ID);
}

#[tokio::test(flavor = "current_thread")]
async fn r1_01_malformed_audiences_are_rejected() {
    let fixture = Fixture::create("r1-01-malformed");
    // Wrong case is well formed, so it reaches the exact-match check.
    let error = fixture
        .resolve("Memory-Atlas")
        .await
        .expect_err("a case variant is not the configured audience");
    assert_eq!(error, RepositoryAuthorizationError::UnexpectedAudience);

    let long = "a".repeat(129);
    for audience in [
        " memory-atlas",
        "memory-atlas ",
        "memory-atlas\t",
        "memory-atlas\0",
        "memory\natlas",
        "",
        long.as_str(),
    ] {
        let error = fixture
            .resolve(audience)
            .await
            .expect_err("a malformed audience must fail");
        assert_eq!(
            error,
            RepositoryAuthorizationError::InvalidAudience,
            "{audience:?}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn r1_01_custom_deployment_audience_requires_exact_match() {
    let mut fixture = Fixture::create_with_audience("r1-01-custom", "custom-service");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    let binding = active_binding(
        fixture
            .resolve("custom-service")
            .await
            .expect("the configured custom audience resolves"),
    );
    assert_eq!(binding.repository_id(), REPOSITORY_ID);
    let error = fixture
        .resolve(AUDIENCE)
        .await
        .expect_err("the default audience is not trusted by a custom deployment");
    assert_eq!(error, RepositoryAuthorizationError::UnexpectedAudience);
}

#[tokio::test(flavor = "current_thread")]
async fn r1_02_invalid_registry_timestamps_fail_closed() {
    let mut fixture = Fixture::create("r1-02-invalid");
    let owner = fixture.user_id.clone();

    // SQLite's canonical-form CHECK accepts a 24:00 hour, which is not a
    // canonical timestamp.
    fixture.seed(
        &owner,
        &RepositorySeed::active(REPOSITORY_ID)
            .with_timestamps(CREATED, Some("2026-02-28T24:00:00Z")),
    );
    let error = fixture
        .resolve(AUDIENCE)
        .await
        .expect_err("a 24:00 hour must fail");
    assert_eq!(
        error,
        RepositoryAuthorizationError::InvalidRegistry,
        "24:00"
    );

    // The schema itself would reject these rows, so the fixture inserts them
    // with the CHECK constraints disabled, as a damaged database could hold.
    let cases: [(&str, &str, Option<&str>); 5] = [
        ("created_at not a date", "not-a-date", Some(ACTIVATED)),
        ("February 30", CREATED, Some("2026-02-30T12:00:00Z")),
        ("month 13", CREATED, Some("2026-13-01T00:00:00Z")),
        (
            "non-leap February 29",
            CREATED,
            Some("2029-02-29T00:00:00Z"),
        ),
        ("activation before creation", ACTIVATED, Some(CREATED)),
    ];
    for (label, created_at, activated_at) in cases {
        fixture.seed_corrupted(
            &owner,
            &RepositorySeed::active(REPOSITORY_ID).with_timestamps(created_at, activated_at),
        );
        let error = fixture.resolve(AUDIENCE).await.expect_err(label);
        assert_eq!(
            error,
            RepositoryAuthorizationError::InvalidRegistry,
            "{label}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn r1_02_valid_leap_day_and_equal_timestamps_bind() {
    let mut fixture = Fixture::create("r1-02-leap");
    let owner = fixture.user_id.clone();
    fixture.seed(
        &owner,
        &RepositorySeed::active(REPOSITORY_ID)
            .with_timestamps("2028-02-29T00:00:00Z", Some("2028-02-29T00:00:00Z")),
    );
    let binding = active_binding(
        fixture
            .resolve(AUDIENCE)
            .await
            .expect("a valid leap day with equal timestamps binds"),
    );
    assert_eq!(binding.repository_id(), REPOSITORY_ID);
}

#[tokio::test(flavor = "current_thread")]
async fn r2_01_leap_seconds_are_rejected() {
    let mut fixture = Fixture::create("r2-01-leap-second");
    let owner = fixture.user_id.clone();
    // The canonical round-trip accepts a leap second, so these corrupted rows
    // used to bind. Both timestamp fields are validated independently.
    for (label, created_at, activated_at) in [
        ("created_at", "2026-01-01T00:00:60Z", Some(ACTIVATED)),
        ("activated_at", CREATED, Some("2026-01-02T23:59:60Z")),
    ] {
        fixture.seed_corrupted(
            &owner,
            &RepositorySeed::active(REPOSITORY_ID).with_timestamps(created_at, activated_at),
        );
        let error = fixture.resolve(AUDIENCE).await.expect_err(label);
        assert_eq!(
            error,
            RepositoryAuthorizationError::InvalidRegistry,
            "{label}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn r2_01_out_of_range_clock_fields_are_rejected() {
    let mut fixture = Fixture::create("r2-01-ranges");
    let owner = fixture.user_id.clone();
    // SQLite's canonical CHECK accepts a 24:00 hour, as R1 measured, so the
    // row is seeded normally. Minute 60 and second 61 are normalized by
    // strftime and therefore need the deliberately corrupted fixture.
    fixture.seed(
        &owner,
        &RepositorySeed::active(REPOSITORY_ID)
            .with_timestamps(CREATED, Some("2026-01-02T24:00:00Z")),
    );
    let error = fixture.resolve(AUDIENCE).await.expect_err("hour 24");
    assert_eq!(
        error,
        RepositoryAuthorizationError::InvalidRegistry,
        "hour 24"
    );
    for value in ["2026-01-02T00:60:00Z", "2026-01-02T00:00:61Z"] {
        fixture.seed_corrupted(
            &owner,
            &RepositorySeed::active(REPOSITORY_ID).with_timestamps(CREATED, Some(value)),
        );
        let error = fixture.resolve(AUDIENCE).await.expect_err(value);
        assert_eq!(
            error,
            RepositoryAuthorizationError::InvalidRegistry,
            "{value}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn r2_02_malformed_created_at_is_rejected_for_every_state() {
    let mut fixture = Fixture::create("r2-02-states");
    let owner = fixture.user_id.clone();
    // Validation now runs before the state mapping. A malformed created_at
    // used to map to Provisioning or Failed because only the active path
    // validated timestamps.
    let cases = [
        (
            "active",
            RepositorySeed::active(REPOSITORY_ID),
            Some(ACTIVATED),
        ),
        (
            "provisioning",
            RepositorySeed::provisioning(REPOSITORY_ID),
            None,
        ),
        ("failed", RepositorySeed::failed(REPOSITORY_ID), None),
    ];
    for (label, seed, activated_at) in cases {
        fixture.seed_corrupted(&owner, &seed.with_timestamps("not-a-date", activated_at));
        let error = fixture.resolve(AUDIENCE).await.expect_err(label);
        assert_eq!(
            error,
            RepositoryAuthorizationError::InvalidRegistry,
            "{label}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn r2_02_state_and_activation_contradictions_are_rejected() {
    let mut fixture = Fixture::create("r2-02-combos");
    let owner = fixture.user_id.clone();
    // The schema forbids these combinations, so the fixture bypasses its
    // CHECK constraints to prove the reader rejects them too.
    let cases = [
        (
            "provisioning with activation",
            RepositorySeed::provisioning(REPOSITORY_ID).with_timestamps(CREATED, Some(ACTIVATED)),
        ),
        (
            "failed with activation",
            RepositorySeed::failed(REPOSITORY_ID).with_timestamps(CREATED, Some(ACTIVATED)),
        ),
        (
            "active without activation",
            RepositorySeed::active(REPOSITORY_ID).with_timestamps(CREATED, None),
        ),
    ];
    for (label, seed) in cases {
        fixture.seed_corrupted(&owner, &seed);
        let error = fixture.resolve(AUDIENCE).await.expect_err(label);
        assert_eq!(
            error,
            RepositoryAuthorizationError::InvalidRegistry,
            "{label}"
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn r2_01_valid_boundary_timestamps_bind() {
    let mut fixture = Fixture::create("r2-01-valid");
    let owner = fixture.user_id.clone();
    let cases = [
        ("leap day", "2028-02-28T23:59:59Z", "2028-02-29T23:59:59Z"),
        (
            "equal timestamps",
            "2028-02-29T23:59:59Z",
            "2028-02-29T23:59:59Z",
        ),
        (
            "ordinary year end of day",
            "2026-12-18T00:00:00Z",
            "2026-12-18T23:59:59Z",
        ),
    ];
    for (label, created_at, activated_at) in cases {
        fixture.seed(
            &owner,
            &RepositorySeed::active(REPOSITORY_ID).with_timestamps(created_at, Some(activated_at)),
        );
        let binding = active_binding(fixture.resolve(AUDIENCE).await.expect(label));
        assert_eq!(binding.repository_id(), REPOSITORY_ID, "{label}");
    }
}

#[tokio::test(flavor = "current_thread")]
async fn r1_03_cross_deployment_isolation() {
    let mut first = Fixture::create("r1-03-first");
    let second = Fixture::create("r1-03-second");
    // A session secret minted by one deployment is unknown to another.
    let error = second
        .authority()
        .resolve_personal_repository_async(&first.session_secret, AUDIENCE)
        .await
        .expect_err("another deployment's session secret must fail");
    assert_eq!(error, RepositoryAuthorizationError::AuthenticationFailed);

    let owner = first.user_id.clone();
    first.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    let binding = active_binding(first.resolve(AUDIENCE).await.expect("resolution"));
    assert!(binding.is_bound_to_deployment(first.authority().data_root()));
    assert!(!binding.is_bound_to_deployment(second.authority().data_root()));
}

#[tokio::test]
async fn evidence_rollback_at_every_write() {
    let mut fixture = Fixture::create("approval-faults");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    let binding = active_binding(fixture.resolve(AUDIENCE).await.unwrap());
    crate::approval_store::rollback_probes(&binding);
}

#[tokio::test(flavor = "current_thread")]
async fn agent_owner_resolution_shares_registry_validation() {
    let mut fixture = Fixture::create("agent-owner");
    let owner = fixture.user_id.clone();
    fixture.seed(&owner, &RepositorySeed::active(REPOSITORY_ID));
    let record = crate::integration::IntegrationCredentialRecord {
        integration_id: "int-agent-1".to_owned(),
        owner_user_id: owner.clone(),
        scopes: "[\"read\"]".to_owned(),
        status: "active".to_owned(),
        credential_hash: Some("a".repeat(64)),
        previous_credential_hash: None,
        grace_expires_at: None,
    };
    let (agent, _) =
        crate::integration::verify_integration_credential(&record, &"a".repeat(64), CREATED)
            .expect("verified agent");
    let resolution = fixture
        .authority()
        .resolve_repository_for_owner(&agent)
        .await
        .expect("agent resolution");
    let binding = active_binding(resolution);
    assert_eq!(binding.repository_id(), REPOSITORY_ID);
    assert_eq!(binding.owner_user_id(), owner.as_str());
    assert_eq!(binding.owner_principal_id(), fixture.principal_id.as_str());
}
