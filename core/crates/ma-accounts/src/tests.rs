//! Private unit tests for the accounts storage foundation.
//!
//! These tests sit inside the crate so they can exercise raw schema
//! behavior, migration rollback and identity validation that the public
//! surface deliberately does not expose. Every assertion runs against a real
//! isolated SQLite database.
//!
//! ACC cases covered here: ACC-005, ACC-006, ACC-007, ACC-008, ACC-009,
//! ACC-014 to ACC-034, ACC-037, ACC-038 and the raw negative cases from
//! section 16 of the MA-IMP-01 brief. Public-API cases live in the
//! integration test files.

use rusqlite::Connection;

use super::error::AccountsError;
use super::migrations::apply_steps;
use super::migrations::MigrationStep;
use super::store::AccountsStore;
use super::store::{validate_repository_reference, validate_repository_reference_pair};
use super::test_support::TestRoot;

const T1: &str = "2026-01-01T00:00:00Z";
const T2: &str = "2026-01-02T00:00:00Z";
const T3: &str = "2026-01-03T00:00:00Z";
const H1: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const H2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const H3: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const PHC: &str = "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g";

fn open_store(tag: &str) -> (TestRoot, AccountsStore) {
    let root = TestRoot::create(tag);
    let store = AccountsStore::initialize(root.path()).expect("initialize accounts store");
    (root, store)
}

#[test]
fn fixture_creation_never_removes_an_existing_directory() {
    use super::test_support::fixture_base;
    let base = fixture_base();
    std::fs::create_dir_all(&base).expect("create fixture base");
    let collision = crate::ids::new_uuid7();
    let sentinel = base.join(format!("unit-sentinel-{}-{collision}", std::process::id()));
    std::fs::create_dir(&sentinel).expect("create sentinel exclusively");
    let marker = sentinel.join("unrelated.txt");
    std::fs::write(&marker, b"keep").expect("write marker");

    let suffixes = [collision, crate::ids::new_uuid7()];
    let mut suffix_iter = suffixes.into_iter();
    let root = TestRoot::create_with_suffixes("unit-sentinel", || {
        suffix_iter.next().expect("suffix available")
    });
    assert_ne!(root.path(), sentinel, "collision must choose another name");
    assert_eq!(
        std::fs::read(&marker).expect("marker readable"),
        b"keep",
        "an existing unrelated directory must remain untouched"
    );

    let owned = root.path().to_path_buf();
    drop(root);
    assert!(!owned.exists(), "cleanup removes only the owned directory");
    assert!(sentinel.exists(), "cleanup must not touch the sentinel");
    std::fs::remove_dir_all(&sentinel).expect("remove test-owned sentinel");
}

fn raw(store: &AccountsStore, sql: &str) {
    store
        .connection_for_test()
        .execute_batch(sql)
        .unwrap_or_else(|error| panic!("raw fixture sql failed: {error}\n{sql}"));
}

fn raw_error(store: &AccountsStore, sql: &str) -> AccountsError {
    store
        .connection_for_test()
        .execute_batch(sql)
        .expect_err("raw sql must fail")
        .into()
}

fn assert_constraint(store: &AccountsStore, sql: &str) {
    let error = raw_error(store, sql);
    assert!(
        matches!(error, AccountsError::ConstraintViolation(_)),
        "expected a constraint violation, got {error:?}\n{sql}"
    );
}

fn seed_base(store: &AccountsStore) {
    raw(
        store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) VALUES
               ('user-1', 'human:user-1', 'user1@example.test', 'User One', 'active', '{T1}', '{T1}'),
               ('user-2', 'human:user-2', 'user2@example.test', 'User Two', 'active', '{T1}', '{T1}');
             INSERT INTO organizations(org_id, name, slug, status, visibility_policy, created_by_user_id, created_at, updated_at) VALUES
               ('org-1', 'Org One', 'org-one', 'active', 'member_all', 'user-1', '{T1}', '{T1}'),
               ('org-2', 'Org Two', 'org-two', 'active', 'member_all', 'user-1', '{T1}', '{T1}');
             INSERT INTO teams(team_id, org_id, name, slug, status, created_at, updated_at) VALUES
               ('team-1', 'org-1', 'Team One', 'team-one', 'active', '{T1}', '{T1}'),
               ('team-2', 'org-1', 'Team Two', 'team-two', 'active', '{T1}', '{T1}'),
               ('team-3', 'org-2', 'Team Three', 'team-three', 'active', '{T1}', '{T1}');"
        ),
    );
}

fn insert_session(store: &AccountsStore, org: Option<&str>, team: Option<&str>, token: &str) {
    let org = org.map_or("NULL".to_owned(), |value| format!("'{value}'"));
    let team = team.map_or("NULL".to_owned(), |value| format!("'{value}'"));
    raw(
        store,
        &format!(
            "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, active_org_id, active_team_id, created_at, expires_at, idle_expires_at, last_used_at) \
             VALUES ('session-1', 'user-1', '{token}', 'password', {org}, {team}, '{T1}', '{T3}', '{T2}', '{T1}');"
        ),
    );
}

// --- schema, migration and identity -----------------------------------------

#[test]
fn newer_schema_version_is_rejected() {
    let (root, store) = open_store("newer-version");
    raw(&store, "PRAGMA user_version = 2;");
    drop(store);
    let error = AccountsStore::open(&root).expect_err("must reject a newer schema");
    assert!(
        matches!(error, AccountsError::UnsupportedSchemaVersion(2)),
        "got {error:?}"
    );
}

#[test]
fn unrelated_database_is_rejected_without_changing_its_pragmas() {
    let root = TestRoot::create("unrelated");
    let path = root.path().join(super::schema::ACCOUNTS_DB_FILENAME);
    let connection = Connection::open(&path).expect("create unrelated database");
    connection
        .execute_batch("CREATE TABLE foreign_data(value TEXT); PRAGMA user_version = 1;")
        .expect("seed unrelated database");
    let mode_before: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("read mode");
    drop(connection);

    let error = AccountsStore::open(&root).expect_err("must reject an unrelated database");
    assert!(
        matches!(error, AccountsError::WrongApplicationId { found: 0, .. }),
        "got {error:?}"
    );
    let error = AccountsStore::initialize(&root).expect_err("must never reinitialize");
    assert!(
        matches!(error, AccountsError::AlreadyExists(_)),
        "got {error:?}"
    );

    let connection = Connection::open(&path).expect("reopen unrelated database");
    let mode_after: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("read mode");
    assert_eq!(
        mode_before, mode_after,
        "identity inspection must not change the journal mode of an unrelated database"
    );
    drop(connection);
}

#[test]
fn failed_migration_rolls_back_schema_identity_and_version() {
    let root = TestRoot::create("migration-failure");
    let path = root.path().join(super::schema::ACCOUNTS_DB_FILENAME);
    let mut connection = Connection::open(&path).expect("open database");
    connection
        .execute_batch("PRAGMA foreign_keys = ON;")
        .expect("pragmas");
    let steps = [MigrationStep {
        version: 1,
        sql: "CREATE TABLE users(user_id TEXT PRIMARY KEY NOT NULL) STRICT; CREATE TABLE broken(",
    }];
    let error = apply_steps(&mut connection, 0, &steps).expect_err("migration must fail");
    assert!(matches!(error, AccountsError::Sqlite(_)), "got {error:?}");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    let application_id: i32 = connection
        .query_row("PRAGMA application_id", [], |row| row.get(0))
        .expect("application id");
    let tables: i64 = connection
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |row| row.get(0),
        )
        .expect("table count");
    assert_eq!((version, application_id, tables), (0, 0, 0));
    drop(connection);
}

#[test]
fn inconsistent_schema_with_valid_identity_is_rejected() {
    let (root, store) = open_store("inconsistent");
    raw(&store, "DROP TABLE auth_rate_limits;");
    drop(store);
    let error = AccountsStore::open(&root).expect_err("must reject an incomplete schema");
    assert!(
        matches!(error, AccountsError::InconsistentSchema(_)),
        "got {error:?}"
    );
}

#[test]
fn foreign_key_violation_is_rejected_on_write() {
    let (_root, store) = open_store("foreign-key");
    let error = raw_error(
        &store,
        &format!(
            "INSERT INTO organizations(org_id, name, slug, status, visibility_policy, created_by_user_id, created_at, updated_at) \
             VALUES ('org-x', 'Org X', 'org-x', 'active', 'member_all', 'missing-user', '{T1}', '{T1}');"
        ),
    );
    assert!(
        matches!(error, AccountsError::ConstraintViolation(_)),
        "got {error:?}"
    );
    drop(store);
}

#[test]
fn existing_database_is_never_reinitialized() {
    let root = TestRoot::create("reuse");
    let path = root.path().join(super::schema::ACCOUNTS_DB_FILENAME);
    let connection = Connection::open(&path).expect("create database");
    connection
        .execute_batch("CREATE TABLE foreign_data(value TEXT);")
        .expect("seed");
    drop(connection);
    let error = AccountsStore::initialize(&root).expect_err("must refuse an existing file");
    assert!(
        matches!(error, AccountsError::AlreadyExists(_)),
        "got {error:?}"
    );
}

// --- users, credentials, sessions -------------------------------------------

#[test]
fn user_identity_and_status_constraints() {
    let (_root, store) = open_store("users");
    seed_base(&store);
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-3', 'human:user-3', 'user1@example.test', 'Third', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-3', 'human:user-1', 'user3@example.test', 'Third', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-3', 'human:user-3', 'user3@example.test', 'Third', 'retired', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('', 'human:user-3', 'user3@example.test', 'Third', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-3', '', 'user3@example.test', 'Third', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-3', 'human:user-3', '', 'Third', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-3', 'human:user-3', 'user3@example.test', '   ', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-3', 'human:user-3', 'user3@example.test', 'Third', 'active', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
         VALUES ('user-3', 'human:user-3', 'user3@example.test', 'Third', 'active', '2026-01-01 00:00:00', '2026-01-01 00:00:00');",
    );
    drop(store);
}

#[test]
fn password_credential_rules() {
    let (_root, store) = open_store("credentials");
    seed_base(&store);
    raw(
        &store,
        &format!(
            "INSERT INTO user_credentials(credential_id, user_id, kind, secret_material, created_at) \
             VALUES ('cred-1', 'user-1', 'password', '{PHC}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_credentials(credential_id, user_id, kind, secret_material, created_at) \
             VALUES ('cred-2', 'user-1', 'password', '{PHC}', '{T1}');"
        ),
    );
    raw(
        &store,
        &format!(
            "UPDATE user_credentials SET revoked_at = '{T2}' WHERE credential_id = 'cred-1'; \
             INSERT INTO user_credentials(credential_id, user_id, kind, secret_material, created_at) \
             VALUES ('cred-2', 'user-1', 'password', '{PHC}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_credentials(credential_id, user_id, kind, secret_material, created_at) \
             VALUES ('cred-3', 'user-2', 'oauth', '{PHC}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_credentials(credential_id, user_id, kind, secret_material, created_at) \
             VALUES ('cred-3', 'missing-user', 'password', '{PHC}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_credentials(credential_id, user_id, kind, secret_material, created_at) \
             VALUES ('cred-3', 'user-2', 'password', 'plaintext-password', '{T1}');"
        ),
    );
    drop(store);
}

#[test]
fn password_credential_material_structure() {
    let (_root, store) = open_store("credential-structure");
    seed_base(&store);
    let insert = |id: &str, user: &str, material: &str| {
        format!(
            "INSERT INTO user_credentials(credential_id, user_id, kind, secret_material, created_at) \
             VALUES ('{id}', '{user}', 'password', '{material}', '{T1}');"
        )
    };
    raw(&store, &insert("cred-ok", "user-1", PHC));
    raw(
        &store,
        &insert(
            "cred-ok-2",
            "user-2",
            "$argon2id$v=19$m=47104,t=1,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        ),
    );
    for (index, bad) in [
        "plaintext-password",
        "",
        "$argon2id$",
        "$argon2id$v=19$m=19456,t=2,p=1$",
        "$argon2id$v=19$m=19456,t=2$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        "$argon2id$v=19$m=0,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        "$argon2id$v=19$m=abc,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        "$argon2id$v=16$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        "$argon2i$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        "$argon2id$v=19$m=19456,t=2,p=1$$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$",
        "$argon2id$v=19$m=19456, t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g",
        "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHRzYWx0c2FsdA$ZmFrZWhhc2hmYWtlaGFzaGZha2VoYXNoZmFrZWhhc2g\\",
    ]
    .iter()
    .enumerate()
    {
        assert_constraint(&store, &insert(&format!("cred-bad-{index}"), "user-1", bad));
    }
    drop(store);
}

#[test]
fn session_context_and_token_rules() {
    let (_root, store) = open_store("sessions");
    seed_base(&store);
    insert_session(&store, Some("org-1"), Some("team-1"), H1);
    raw(&store, "DELETE FROM user_sessions;");
    insert_session(&store, Some("org-1"), None, H1);
    raw(&store, "DELETE FROM user_sessions;");
    insert_session(&store, None, None, H1);
    raw(&store, "DELETE FROM user_sessions;");

    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, active_org_id, active_team_id, created_at, expires_at, idle_expires_at, last_used_at) \
             VALUES ('session-x', 'user-1', '{H1}', 'password', 'org-1', 'team-3', '{T1}', '{T3}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, active_org_id, active_team_id, created_at, expires_at, idle_expires_at, last_used_at) \
             VALUES ('session-x', 'user-1', '{H1}', 'password', NULL, 'team-1', '{T1}', '{T3}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, created_at, expires_at, idle_expires_at, last_used_at) \
             VALUES ('session-x', 'user-1', 'short', 'password', '{T1}', '{T3}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, created_at, expires_at, idle_expires_at, last_used_at) \
             VALUES ('session-x', 'user-1', '{H1}', 'password', '{T1}', '{T2}', '{T3}', '{T1}');"
        ),
    );
    raw(
        &store,
        &format!(
            "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, created_at, expires_at, idle_expires_at, last_used_at) \
             VALUES ('session-1', 'user-1', '{H1}', 'password', '{T1}', '{T3}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO user_sessions(session_id, user_id, token_hash, auth_method, created_at, expires_at, idle_expires_at, last_used_at) \
             VALUES ('session-2', 'user-1', '{H1}', 'password', '{T1}', '{T3}', '{T2}', '{T1}');"
        ),
    );
    drop(store);
}

// --- organizations, teams and memberships -----------------------------------

#[test]
fn organization_and_team_membership_rules() {
    let (_root, store) = open_store("memberships");
    seed_base(&store);
    raw(
        &store,
        &format!(
            "INSERT INTO organization_memberships(org_id, user_id, role, status, joined_at, updated_at) \
             VALUES ('org-1', 'user-1', 'owner', 'active', '{T1}', '{T1}'); \
             INSERT INTO team_memberships(team_id, user_id, role, status, joined_at, updated_at) \
             VALUES ('team-1', 'user-1', 'admin', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO organization_memberships(org_id, user_id, role, status, joined_at, updated_at) \
             VALUES ('org-1', 'user-1', 'member', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO organization_memberships(org_id, user_id, role, status, joined_at, updated_at) \
             VALUES ('org-1', 'user-2', 'superuser', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO team_memberships(team_id, user_id, role, status, joined_at, updated_at) \
             VALUES ('team-1', 'user-1', 'member', 'active', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO team_memberships(team_id, user_id, role, status, joined_at, updated_at) \
             VALUES ('team-1', 'user-2', 'owner', 'active', '{T1}', '{T1}');"
        ),
    );
    drop(store);
}

#[test]
fn team_slug_uniqueness_is_per_organization() {
    let (_root, store) = open_store("team-slug");
    seed_base(&store);
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO teams(team_id, org_id, name, slug, status, created_at, updated_at) \
             VALUES ('team-x', 'org-1', 'Duplicate', 'team-one', 'active', '{T1}', '{T1}');"
        ),
    );
    raw(
        &store,
        &format!(
            "INSERT INTO teams(team_id, org_id, name, slug, status, created_at, updated_at) \
             VALUES ('team-x', 'org-2', 'Same Slug Other Org', 'team-one', 'active', '{T1}', '{T1}');"
        ),
    );
    drop(store);
}

#[test]
fn organization_visibility_and_status_rules() {
    let (_root, store) = open_store("organizations");
    seed_base(&store);
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO organizations(org_id, name, slug, status, visibility_policy, created_by_user_id, created_at, updated_at) \
             VALUES ('org-x', 'Org X', 'org-x', 'active', 'public', 'user-1', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO organizations(org_id, name, slug, status, visibility_policy, created_by_user_id, created_at, updated_at) \
             VALUES ('org-x', 'Org X', 'org-x', 'deleted', 'member_all', 'user-1', '{T1}', '{T1}');"
        ),
    );
    drop(store);
}

// --- invites and reset tokens -------------------------------------------------

#[test]
fn invite_acceptance_state_is_consistent() {
    let (_root, store) = open_store("invites");
    seed_base(&store);
    raw(
        &store,
        &format!(
            "INSERT INTO invites(invite_id, org_id, email, invited_by_user_id, token_hash, status, expires_at, created_at) \
             VALUES ('invite-1', 'org-1', 'invitee@example.test', 'user-1', '{H1}', 'pending', '{T3}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO invites(invite_id, org_id, email, invited_by_user_id, token_hash, status, expires_at, created_at, accepted_at) \
             VALUES ('invite-2', 'org-1', 'other@example.test', 'user-1', '{H2}', 'pending', '{T3}', '{T1}', '{T2}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO invites(invite_id, org_id, email, invited_by_user_id, token_hash, status, expires_at, created_at) \
             VALUES ('invite-2', 'org-1', 'other@example.test', 'user-1', '{H2}', 'accepted', '{T3}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO invites(invite_id, org_id, email, invited_by_user_id, token_hash, status, expires_at, created_at, acceptance_attempts) \
             VALUES ('invite-2', 'org-1', 'other@example.test', 'user-1', '{H2}', 'pending', '{T3}', '{T1}', -1);"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO invites(invite_id, org_id, email, invited_by_user_id, token_hash, status, expires_at, created_at) \
             VALUES ('invite-2', 'org-1', 'other@example.test', 'user-1', 'not-a-hash', 'pending', '{T3}', '{T1}');"
        ),
    );
    raw(
        &store,
        &format!(
            "UPDATE invites SET status = 'accepted', accepted_at = '{T2}', accepted_user_id = 'user-2' WHERE invite_id = 'invite-1';"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO invites(invite_id, org_id, email, invited_by_user_id, token_hash, status, expires_at, created_at) \
             VALUES ('invite-3', 'org-1', 'third@example.test', 'user-1', '{H3}', 'pending', '{T1}', '{T2}');"
        ),
    );
    drop(store);
}

#[test]
fn password_reset_token_rules() {
    let (_root, store) = open_store("reset-tokens");
    seed_base(&store);
    raw(
        &store,
        &format!(
            "INSERT INTO password_reset_tokens(reset_id, user_id, token_hash, expires_at, created_at) \
             VALUES ('reset-1', 'user-1', '{H1}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO password_reset_tokens(reset_id, user_id, token_hash, expires_at, created_at, attempts) \
             VALUES ('reset-2', 'user-1', '{H2}', '{T2}', '{T1}', -1);"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO password_reset_tokens(reset_id, user_id, token_hash, expires_at, created_at) \
             VALUES ('reset-2', 'user-1', 'plain-token', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO password_reset_tokens(reset_id, user_id, token_hash, expires_at, created_at) \
             VALUES ('reset-2', 'user-1', '{H2}', '{T1}', '{T2}');"
        ),
    );
    drop(store);
}

// --- sharing grants ----------------------------------------------------------

#[test]
fn sharing_grant_rules() {
    let (_root, store) = open_store("grants");
    seed_base(&store);
    let valid = |grant: &str,
                 source_team: &str,
                 target_team: &str,
                 memory: &str,
                 collection: &str,
                 capability: &str,
                 status: &str,
                 revoked_at: &str,
                 revoked_by: &str| {
        format!(
            "INSERT INTO sharing_grants(grant_id, org_id, source_team_id, source_memory_id, source_collection_id, target_team_id, capability, granted_by_user_id, status, created_at, updated_at, revoked_at, revoked_by_user_id) \
             VALUES ('{grant}', 'org-1', '{source_team}', {memory}, {collection}, '{target_team}', '{capability}', 'user-1', '{status}', '{T1}', '{T1}', {revoked_at}, {revoked_by});"
        )
    };
    raw(
        &store,
        &valid(
            "grant-1", "team-1", "team-2", "'mem-1'", "NULL", "read", "active", "NULL", "NULL",
        ),
    );
    assert_constraint(
        &store,
        &valid(
            "grant-2", "team-1", "team-2", "'mem-1'", "NULL", "write", "active", "NULL", "NULL",
        ),
    );
    assert_constraint(
        &store,
        &valid(
            "grant-2", "team-1", "team-3", "'mem-1'", "NULL", "read", "active", "NULL", "NULL",
        ),
    );
    assert_constraint(
        &store,
        &valid(
            "grant-2", "team-1", "team-2", "NULL", "NULL", "read", "active", "NULL", "NULL",
        ),
    );
    assert_constraint(
        &store,
        &valid(
            "grant-2", "team-1", "team-2", "'mem-1'", "'col-1'", "read", "active", "NULL", "NULL",
        ),
    );
    assert_constraint(
        &store,
        &valid(
            "grant-2", "team-1", "team-1", "'mem-1'", "NULL", "read", "active", "NULL", "NULL",
        ),
    );
    assert_constraint(
        &store,
        &valid(
            "grant-2", "team-1", "team-2", "'mem-1'", "NULL", "read", "revoked", "NULL", "NULL",
        ),
    );
    assert_constraint(
        &store,
        &valid(
            "grant-2",
            "team-1",
            "team-2",
            "'mem-1'",
            "NULL",
            "read",
            "active",
            "'2026-01-02T00:00:00Z'",
            "NULL",
        ),
    );
    raw(
        &store,
        &valid(
            "grant-2",
            "team-1",
            "team-2",
            "'mem-1'",
            "NULL",
            "read",
            "revoked",
            "'2026-01-02T00:00:00Z'",
            "'user-2'",
        ),
    );
    drop(store);
}

// --- integrations ------------------------------------------------------------

#[test]
fn integration_credential_rules() {
    let (_root, store) = open_store("integrations");
    seed_base(&store);
    raw(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, created_at) \
             VALUES ('int-1', 'user-1', 'opencode', '[\"memory:read\"]', 'active', '{H1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, created_at) \
             VALUES ('int-x', 'user-1', 'opencode', '[]', 'active', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, created_at) \
             VALUES ('int-x', 'user-1', 'opencode', '[]', 'suspended', '{H1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, previous_credential_hash, created_at) \
             VALUES ('int-x', 'user-1', 'opencode', '[]', 'suspended', '{H2}', '{H3}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, grace_expires_at, created_at) \
             VALUES ('int-x', 'user-1', 'opencode', '[]', 'suspended', '{H2}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, previous_credential_hash, grace_expires_at, created_at) \
             VALUES ('int-x', 'user-1', 'opencode', '[]', 'suspended', '{H2}', '{H2}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, previous_credential_hash, grace_expires_at, created_at) \
             VALUES ('int-x', 'user-1', 'opencode', '[]', 'suspended', '{H1}', '{H2}', '{T2}', '{T1}');"
        ),
    );
    raw(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, previous_credential_hash, grace_expires_at, created_at) \
             VALUES ('int-2', 'user-1', 'opencode', '[]', 'suspended', '{H2}', '{H3}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, created_at) \
             VALUES ('int-3', 'user-1', 'opencode', '[]', 'suspended', '{H2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, previous_credential_hash, grace_expires_at, created_at) \
             VALUES ('int-3', 'user-1', 'opencode', '[]', 'suspended', '{H3}', '{H2}', '{T2}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, created_at) \
             VALUES ('int-3', 'user-1', 'opencode', 'not-json', 'suspended', '{H3}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO integrations(integration_id, owner_user_id, platform, scopes, status, credential_hash, created_at) \
             VALUES ('int-3', 'missing-user', 'opencode', '[]', 'suspended', '{H3}', '{T1}');"
        ),
    );
    drop(store);
}

// --- repositories ------------------------------------------------------------

#[test]
fn repository_registry_rules() {
    let (_root, store) = open_store("repositories");
    seed_base(&store);
    let insert = |id: &str,
                  kind: &str,
                  owner: &str,
                  root_ref: &str,
                  database_ref: &str,
                  state: &str,
                  activated: &str| {
        format!(
            "INSERT INTO repositories(repository_id, kind, owner_id, root_ref, database_ref, provisioning_state, created_at, activated_at) \
             VALUES ('{id}', '{kind}', '{owner}', '{root_ref}', '{database_ref}', '{state}', '{T1}', {activated});"
        )
    };
    raw(
        &store,
        &insert(
            "repo-1",
            "user",
            "user-1",
            "users/user-1",
            "users/user-1/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "user",
            "user-1",
            "users/x",
            "users/x/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-1",
            "users/user-1",
            "orgs/org-1/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "orgs/org-2",
            "users/user-1/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "orgs/org-2",
            "orgs/org-2/.state/operational.sqlite3",
            "unknown",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "orgs/org-2",
            "orgs/org-2/.state/operational.sqlite3",
            "active",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "orgs/org-2",
            "orgs/org-2/.state/operational.sqlite3",
            "provisioning",
            &format!("'{T1}'"),
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "/absolute",
            "orgs/org-2/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "C:/absolute",
            "orgs/org-2/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "orgs\\org-2",
            "orgs/org-2/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "orgs/../org-2",
            "orgs/org-2/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "same/ref",
            "same/ref",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-x",
            "org",
            "org-2",
            "orgs/org-2/",
            "orgs/org-2/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    raw(
        &store,
        &insert(
            "repo-2",
            "org",
            "org-1",
            "orgs/org-1",
            "orgs/org-1/.state/operational.sqlite3",
            "active",
            &format!("'{T1}'"),
        ),
    );
    // A dot inside a segment is not a parent segment.
    raw(
        &store,
        &insert(
            "repo-3",
            "user",
            "user-2",
            "a..b",
            "a..b/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &insert(
            "repo-4",
            "user",
            "user-3",
            ".",
            "users/user-3/.state/operational.sqlite3",
            "provisioning",
            "NULL",
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO repositories(repository_id, kind, owner_id, root_ref, database_ref, provisioning_state, created_at, activated_at) \
             VALUES ('repo-5', 'user', 'user-4', 'a' || char(1) || 'b', 'users/user-4/.state/operational.sqlite3', 'provisioning', '{T1}', NULL);"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO repositories(repository_id, kind, owner_id, root_ref, database_ref, provisioning_state, created_at, activated_at) \
             VALUES ('repo-6', 'user', 'user-5', CAST(X'610062' AS TEXT), 'users/user-5/.state/operational.sqlite3', 'provisioning', '{T1}', NULL);"
        ),
    );
    drop(store);
}

#[test]
fn repository_reference_validation_rules() {
    for good in [
        "users/user-1",
        "orgs/org-1/.state/operational.sqlite3",
        "a/b/c",
        "a..b",
        "orgs/org-1/team-alpha_2",
    ] {
        validate_repository_reference(good)
            .unwrap_or_else(|error| panic!("{good} must pass: {error}"));
    }
    for bad in [
        "",
        "/absolute",
        "//server/share",
        "\\absolute",
        "C:/drive",
        "C:relative",
        "a\\b",
        "a//b",
        "./a",
        "a/./b",
        "a/.",
        ".",
        "..",
        "../a",
        "a/../b",
        "a/..",
        "a/",
        "a\u{0}b",
        "a\u{1}b",
        "a\nb",
    ] {
        assert!(
            validate_repository_reference(bad).is_err(),
            "{bad:?} must be rejected"
        );
    }
}

#[test]
fn repository_reference_pair_rules() {
    validate_repository_reference_pair("users/user-1", "users/user-1/.state/operational.sqlite3")
        .expect("distinct valid pair");
    for (root, database) in [
        ("users/user-1", "users/user-1"),
        ("users/user-1", "a\\b"),
        ("a/../b", "orgs/org-1/.state/operational.sqlite3"),
    ] {
        assert!(
            validate_repository_reference_pair(root, database).is_err(),
            "pair ({root:?}, {database:?}) must be rejected"
        );
    }
}

fn insert_repository(
    store: &AccountsStore,
    id: &str,
    kind: &str,
    owner: &str,
    root_ref: &str,
    database_ref: &str,
    state: &str,
    activated_at: Option<&str>,
) {
    let activated = activated_at.map_or("NULL".to_owned(), |value| format!("'{value}'"));
    raw(
        store,
        &format!(
            "INSERT INTO repositories(repository_id, kind, owner_id, root_ref, database_ref, provisioning_state, created_at, activated_at) \
             VALUES ('{id}', '{kind}', '{owner}', '{root_ref}', '{database_ref}', '{state}', '{T1}', {activated});"
        ),
    );
}

#[test]
fn personal_repository_lookup_returns_the_persisted_row() {
    let (_root, store) = open_store("personal-repository-lookup");
    seed_base(&store);
    let repository_id = "0198d3a2-4b5c-7000-8000-000000000001";
    let root_ref = format!("repositories/{repository_id}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");
    insert_repository(
        &store,
        repository_id,
        "user",
        "user-1",
        &root_ref,
        &database_ref,
        "active",
        Some(T2),
    );
    let row = store
        .find_personal_repository("user-1")
        .expect("lookup")
        .expect("row");
    assert_eq!(row.repository_id, repository_id);
    assert_eq!(row.kind, "user");
    assert_eq!(row.owner_id, "user-1");
    assert_eq!(row.root_ref, root_ref);
    assert_eq!(row.database_ref, database_ref);
    assert_eq!(row.provisioning_state, "active");
    assert_eq!(row.created_at, T1);
    assert_eq!(row.activated_at.as_deref(), Some(T2));
}

#[test]
fn personal_repository_lookup_absence_returns_none() {
    let (_root, store) = open_store("personal-repository-absent");
    seed_base(&store);
    assert_eq!(
        store.find_personal_repository("user-1").expect("lookup"),
        None
    );
}

#[test]
fn personal_repository_lookup_ignores_organization_repositories() {
    let (_root, store) = open_store("personal-repository-org");
    seed_base(&store);
    insert_repository(
        &store,
        "org-repo-1",
        "org",
        "user-1",
        "orgs/org-1",
        "orgs/org-1/.state/operational.sqlite3",
        "provisioning",
        None,
    );
    assert_eq!(
        store.find_personal_repository("user-1").expect("lookup"),
        None,
        "an organization repository is not a personal repository"
    );
    insert_repository(
        &store,
        "0198d3a2-4b5c-7000-8000-000000000001",
        "user",
        "user-1",
        "repositories/0198d3a2-4b5c-7000-8000-000000000001",
        "repositories/0198d3a2-4b5c-7000-8000-000000000001/.state/repository.sqlite3",
        "provisioning",
        None,
    );
    let row = store
        .find_personal_repository("user-1")
        .expect("lookup")
        .expect("row");
    assert_eq!(row.kind, "user");
    let organizations: i64 = store
        .connection_for_test()
        .query_row(
            "SELECT count(*) FROM repositories WHERE kind = 'org'",
            [],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(organizations, 1, "the organization row is preserved");
}

#[test]
fn personal_repository_lookup_is_scoped_to_the_owner() {
    let (_root, store) = open_store("personal-repository-owner-scope");
    seed_base(&store);
    insert_repository(
        &store,
        "0198d3a2-4b5c-7000-8000-000000000002",
        "user",
        "user-2",
        "repositories/0198d3a2-4b5c-7000-8000-000000000002",
        "repositories/0198d3a2-4b5c-7000-8000-000000000002/.state/repository.sqlite3",
        "provisioning",
        None,
    );
    assert_eq!(
        store.find_personal_repository("user-1").expect("lookup"),
        None,
        "another owner's repository must not be returned"
    );
}

#[test]
fn personal_repository_lookup_rejects_invalid_owner_ids() {
    let (_root, store) = open_store("personal-repository-owner");
    for owner in ["", "user\u{0}1"] {
        assert!(
            matches!(
                store.find_personal_repository(owner),
                Err(AccountsError::InvalidInput(_))
            ),
            "{owner:?} must be rejected"
        );
    }
}

// --- R1 schema integrity (IMP01-F01) ----------------------------------------

fn schema_fixture(transform: impl FnOnce(&str) -> String) -> Connection {
    let connection = Connection::open_in_memory().expect("open in-memory fixture");
    connection
        .execute_batch(&transform(super::schema::SCHEMA_V1))
        .expect("apply modified fixture schema");
    connection
}

fn replace_once(source: &str, from: &str, to: &str) -> String {
    let count = source.matches(from).count();
    assert_eq!(
        count, 1,
        "fixture anchor must occur once: {from:?} (found {count})"
    );
    source.replacen(from, to, 1)
}

fn assert_structural_rejection(connection: &Connection) {
    let error = super::migrations::verify_schema(connection)
        .expect_err("structural drift must be rejected");
    assert!(
        matches!(error, AccountsError::InconsistentSchema(_)),
        "got {error:?}"
    );
}

fn schema_dump(connection: &Connection) -> Vec<(String, String, Option<String>)> {
    let mut statement = connection
        .prepare("SELECT type, name, sql FROM sqlite_master ORDER BY type, name")
        .expect("prepare schema dump");
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .expect("query schema dump")
        .map(|row| row.expect("schema row"))
        .collect()
}

#[test]
fn schema_r1_01_changed_column_type_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "    display_name TEXT,\n",
            "    display_name INTEGER,\n",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_02_missing_not_null_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "    principal_id TEXT NOT NULL UNIQUE CHECK(length(principal_id) > 0),",
            "    principal_id TEXT UNIQUE CHECK(length(principal_id) > 0),",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_03_missing_foreign_key_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "    created_by_user_id TEXT NOT NULL REFERENCES users(user_id),\n",
            "    created_by_user_id TEXT NOT NULL,\n",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_04_removed_uniqueness_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "    email TEXT NOT NULL UNIQUE CHECK(length(email) > 0 AND instr(email, '@') > 1),\n",
            "    email TEXT NOT NULL CHECK(length(email) > 0 AND instr(email, '@') > 1),\n",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_05_weakened_check_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "CHECK(status IN ('active', 'disabled'))",
            "CHECK(status IN ('active', 'disabled', 'retired'))",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_06_index_with_different_columns_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "CREATE INDEX ix_user_credentials_user ON user_credentials(user_id);",
            "CREATE INDEX ix_user_credentials_user ON user_credentials(credential_id);",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_07_changed_partial_index_predicate_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "    ON user_credentials(user_id) WHERE kind = 'password' AND revoked_at IS NULL;",
            "    ON user_credentials(user_id) WHERE kind = 'password';",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_08_changed_trigger_definition_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "BEFORE UPDATE OF credential_hash, previous_credential_hash ON integrations",
            "BEFORE UPDATE ON integrations",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_09_missing_strict_table_is_rejected() {
    let connection = schema_fixture(|ddl| {
        replace_once(
            ddl,
            "CHECK(updated_at >= created_at)\n) STRICT;\n\nCREATE TABLE organizations(",
            "CHECK(updated_at >= created_at)\n);\n\nCREATE TABLE organizations(",
        )
    });
    assert_structural_rejection(&connection);
}

#[test]
fn schema_r1_10_valid_unmodified_schema_reopens_successfully() {
    let (root, store) = open_store("schema-r1-valid");
    drop(store);
    let reopened = AccountsStore::open(root.path()).expect("valid schema reopens");
    assert_eq!(reopened.table_names().expect("tables").len(), 14);
}

#[test]
fn schema_r1_11_unsupported_schema_is_rejected_without_destructive_repair() {
    let (root, store) = open_store("schema-r1-norepair");
    drop(store);
    let path = root.path().join(super::schema::ACCOUNTS_DB_FILENAME);
    let connection = Connection::open(&path).expect("raw open");
    connection
        .execute_batch(
            "DROP INDEX ix_user_credentials_user; \
             CREATE INDEX ix_user_credentials_user ON user_credentials(credential_id);",
        )
        .expect("introduce schema drift");
    let mode: String = connection
        .query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))
        .expect("set a non-WAL journal mode");
    assert_eq!(mode.to_ascii_lowercase(), "delete");
    let before = schema_dump(&connection);
    drop(connection);

    let error = AccountsStore::open(root.path()).expect_err("drifted schema must be rejected");
    assert!(
        matches!(error, AccountsError::InconsistentSchema(_)),
        "got {error:?}"
    );

    let connection = Connection::open(&path).expect("raw reopen");
    let after = schema_dump(&connection);
    let mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("read journal mode");
    assert_eq!(
        before, after,
        "rejection must not repair or recreate schema objects"
    );
    assert_eq!(
        mode.to_ascii_lowercase(),
        "delete",
        "rejection must not change the journal mode before compatibility is known"
    );
}
// --- audit and rate limits ----------------------------------------------------

#[test]
fn audit_details_must_be_a_json_object() {
    let (_root, store) = open_store("audit-details");
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO accounts_audit_events(audit_id, occurred_at, event_type, request_id, target_kind, target_id, result, details) \
             VALUES ('audit-1', '{T1}', 'user.created', 'req-1', 'user', 'user-1', 'success', '[]');"
        ),
    );
    let error = raw_error(
        &store,
        &format!(
            "INSERT INTO accounts_audit_events(audit_id, occurred_at, event_type, request_id, target_kind, target_id, result, details) \
             VALUES ('audit-1', '{T1}', 'user.created', 'req-1', 'user', 'user-1', 'success', 'not-json');"
        ),
    );
    assert!(
        matches!(
            error,
            AccountsError::ConstraintViolation(_) | AccountsError::Sqlite(_)
        ),
        "got {error:?}"
    );
    raw(
        &store,
        &format!(
            "INSERT INTO accounts_audit_events(audit_id, occurred_at, event_type, request_id, target_kind, target_id, result, details) \
             VALUES ('audit-1', '{T1}', 'user.created', 'req-1', 'user', 'user-1', 'success', '{{\"actor\":\"user-1\"}}');"
        ),
    );
    drop(store);
}

#[test]
fn audit_references_survive_target_deactivation() {
    let (_root, store) = open_store("audit-survives");
    seed_base(&store);
    raw(
        &store,
        &format!(
            "INSERT INTO accounts_audit_events(audit_id, occurred_at, event_type, request_id, actor_user_id, target_kind, target_id, result, details) \
             VALUES ('audit-1', '{T1}', 'user.disabled', 'req-1', 'user-1', 'user', 'user-1', 'success', '{{}}'); \
             UPDATE users SET status = 'disabled', updated_at = '{T2}' WHERE user_id = 'user-1';"
        ),
    );
    let count: i64 = store
        .connection_for_test()
        .query_row(
            "SELECT count(*) FROM accounts_audit_events WHERE target_id = 'user-1'",
            [],
            |row| row.get(0),
        )
        .expect("audit count");
    assert_eq!(count, 1);
    drop(store);
}

#[test]
fn rate_limit_rules() {
    let (_root, store) = open_store("rate-limits");
    raw(
        &store,
        &format!(
            "INSERT INTO auth_rate_limits(bucket, subject_hash, window_started_at, updated_at) \
             VALUES ('login_email', '{H1}', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO auth_rate_limits(bucket, subject_hash, window_started_at, attempt_count, updated_at) \
             VALUES ('login_ip', '{H2}', '{T1}', -1, '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO auth_rate_limits(bucket, subject_hash, window_started_at, updated_at) \
             VALUES ('unknown_bucket', '{H2}', '{T1}', '{T1}');"
        ),
    );
    assert_constraint(
        &store,
        &format!(
            "INSERT INTO auth_rate_limits(bucket, subject_hash, window_started_at, updated_at) \
             VALUES ('login_ip', 'short', '{T1}', '{T1}');"
        ),
    );
    drop(store);
}

// --- R1 audit semantic binding (IMP01-F02) ---------------------------------

fn valid_user_created_event() -> super::audit::NewAuditEvent {
    let context = super::audit::AuditContext {
        audit_id: "audit-r1".to_owned(),
        occurred_at: T1.to_owned(),
        request_id: "request-r1".to_owned(),
        actor_user_id: Some("user-1".to_owned()),
        actor_principal_id: None,
        org_id: None,
        team_id: None,
        details: super::audit::AuditDetails::empty(),
    };
    super::audit::user_created_event("user-1", &context).expect("valid event")
}

fn assert_bad_event_rejected(event: super::audit::NewAuditEvent) {
    let (root, store) = open_store("audit-r1-bad");
    let validation = super::audit::validate_user_created_event(&event, "user-1");
    assert!(validation.is_err(), "validation must reject the event");
    let insertion =
        super::audit::insert_user_created_audit(store.connection_for_test(), &event, "user-1");
    assert!(insertion.is_err(), "insertion must reject the event");
    let count: i64 = store
        .connection_for_test()
        .query_row("SELECT count(*) FROM accounts_audit_events", [], |row| {
            row.get(0)
        })
        .expect("audit count");
    assert_eq!(count, 0, "rejected audit event must not be committed");
    drop(store);
    drop(root);
}

#[test]
fn audit_r1_02_different_target_user_cannot_be_audited() {
    let mut event = valid_user_created_event();
    event.target_id = "user-2".to_owned();
    assert_bad_event_rejected(event);
}

#[test]
fn audit_r1_03_unrelated_target_category_cannot_be_audited() {
    let mut event = valid_user_created_event();
    event.target_kind = "organization".to_owned();
    assert_bad_event_rejected(event);
}

#[test]
fn audit_r1_04_incorrect_event_type_cannot_be_audited() {
    let mut event = valid_user_created_event();
    event.event_type = "user.deleted".to_owned();
    assert_bad_event_rejected(event);
}

#[test]
fn audit_r1_05_successful_mutation_cannot_carry_a_failed_result() {
    let mut event = valid_user_created_event();
    event.result = "failure".to_owned();
    assert_bad_event_rejected(event);
}

const BOOTSTRAP_PASSWORD: &str = "correct horse battery staple";

fn bootstrap_account(email: &str) -> super::store::NewBootstrapAccount {
    let credential = super::password::PasswordPolicy::approved()
        .hash(BOOTSTRAP_PASSWORD)
        .expect("hash bootstrap password");
    super::store::NewBootstrapAccount::new(
        super::email::EmailIdentifier::parse(email).expect("valid email"),
        "Ada Lovelace",
        None,
        credential,
    )
}

#[test]
fn bootstrap_creates_user_credential_and_mandatory_audit() {
    let root = TestRoot::create("bootstrap");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let record = store
        .bootstrap_first_account(&bootstrap_account("Ada@Example.Test"))
        .expect("bootstrap");
    assert!(!record.user_id.is_empty());
    assert_eq!(record.principal_id, format!("human:{}", record.user_id));

    let user = store.user(&record.user_id).expect("read").expect("user");
    assert_eq!(user.email, "ada@example.test", "stored normalized");
    assert_eq!(user.status, "active");
    let credential = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("one credential");
    let verification = credential
        .verify(
            BOOTSTRAP_PASSWORD,
            &super::password::PasswordPolicy::approved(),
        )
        .expect("verify")
        .expect("verified");
    assert!(!verification.needs_upgrade());
    let audits: i64 = store
        .connection_for_test()
        .query_row(
            "SELECT count(*) FROM accounts_audit_events WHERE event_type = 'auth.bootstrap'",
            [],
            |row| row.get(0),
        )
        .expect("audit count");
    assert_eq!(audits, 1);
    assert!(!store.bootstrap_permitted().expect("eligibility"));
}

#[test]
fn bootstrap_is_rejected_after_the_first_account() {
    let root = TestRoot::create("bootstrap-twice");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .bootstrap_first_account(&bootstrap_account("ada@example.test"))
        .expect("bootstrap");
    let error = store
        .bootstrap_first_account(&bootstrap_account("grace@example.test"))
        .expect_err("second bootstrap must fail");
    assert!(matches!(error, AccountsError::BootstrapAlreadyCompleted));
}

#[test]
fn bootstrap_rolls_back_user_when_credential_insert_fails() {
    let root = TestRoot::create("bootstrap-credential-failure");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .connection_for_test()
        .execute_batch(
            "CREATE TRIGGER forced_credential_failure BEFORE INSERT ON user_credentials \
             BEGIN SELECT RAISE(ABORT, 'forced credential failure'); END;",
        )
        .expect("install trigger");
    let error = store
        .bootstrap_first_account(&bootstrap_account("ada@example.test"))
        .expect_err("bootstrap must fail");
    assert!(matches!(
        error,
        AccountsError::ConstraintViolation(_) | AccountsError::Sqlite(_)
    ));
    let (users, credentials, audits): (i64, i64, i64) = store
        .connection_for_test()
        .query_row(
            "SELECT (SELECT count(*) FROM users), \
                    (SELECT count(*) FROM user_credentials), \
                    (SELECT count(*) FROM accounts_audit_events)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("counts");
    assert_eq!((users, credentials, audits), (0, 0, 0));
}

#[test]
fn bootstrap_rolls_back_everything_when_audit_insert_fails() {
    let root = TestRoot::create("bootstrap-audit-failure");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .connection_for_test()
        .execute_batch(
            "CREATE TRIGGER forced_audit_failure BEFORE INSERT ON accounts_audit_events \
             BEGIN SELECT RAISE(ABORT, 'forced audit failure'); END;",
        )
        .expect("install trigger");
    let error = store
        .bootstrap_first_account(&bootstrap_account("ada@example.test"))
        .expect_err("bootstrap must fail");
    assert!(matches!(error, AccountsError::AuditFailure));
    let (users, credentials): (i64, i64) = store
        .connection_for_test()
        .query_row(
            "SELECT (SELECT count(*) FROM users), (SELECT count(*) FROM user_credentials)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("counts");
    assert_eq!((users, credentials), (0, 0));
}

#[test]
fn normalized_email_lookup_is_consistent_and_collisions_fail_closed() {
    let root = TestRoot::create("email-lookup");
    let store = AccountsStore::initialize(root.path()).expect("initialize");
    raw(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-1', 'human:user-1', 'User@Example.Test', 'User One', 'active', '{T1}', '{T1}')"
        ),
    );
    let email = super::email::EmailIdentifier::parse("  user@example.test  ").expect("email");
    let found = store
        .find_user_by_normalized_email(&email)
        .expect("lookup")
        .expect("one match");
    assert_eq!(found.user_id, "user-1");

    raw(
        &store,
        &format!(
            "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
             VALUES ('user-2', 'human:user-2', 'user@example.test ', 'User Two', 'active', '{T1}', '{T1}')"
        ),
    );
    let error = store
        .find_user_by_normalized_email(&email)
        .expect_err("collision must fail closed");
    assert!(matches!(error, AccountsError::EmailCollision));
}

#[test]
fn credential_upgrade_is_conditional_and_transactionally_audited() {
    let root = TestRoot::create("credential-upgrade");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let record = store
        .bootstrap_first_account(&bootstrap_account("ada@example.test"))
        .expect("bootstrap");
    let credential = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("credential");
    let raised = super::password::PasswordPolicy::with_upgrade_target(
        super::password::ARGON2_MEMORY_KIB * 2,
        3,
        1,
    )
    .expect("raised policy");
    let verified = credential
        .verify_and_prepare_upgrade(BOOTSTRAP_PASSWORD, &raised)
        .expect("verify")
        .expect("verified");
    assert!(verified.needs_upgrade());

    store
        .apply_verified_password_upgrade(&verified)
        .expect("upgrade");
    let after = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("credential");
    assert!(!after.matches(&credential), "stored material changed");
    let recheck = after
        .verify(BOOTSTRAP_PASSWORD, &raised)
        .expect("verify")
        .expect("verified");
    assert!(!recheck.needs_upgrade(), "credential reached the target");
    let audits: i64 = store
        .connection_for_test()
        .query_row(
            "SELECT count(*) FROM accounts_audit_events WHERE event_type = 'auth.password.upgraded'",
            [],
            |row| row.get(0),
        )
        .expect("audit count");
    assert_eq!(audits, 1);

    let stale = store
        .apply_verified_password_upgrade(&verified)
        .expect_err("applied upgrade must not replay");
    assert!(matches!(stale, AccountsError::CredentialChanged));
}

#[test]
fn credential_upgrade_requires_a_prepared_replacement() {
    let root = TestRoot::create("credential-upgrade-invalid");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let record = store
        .bootstrap_first_account(&bootstrap_account("ada@example.test"))
        .expect("bootstrap");
    let credential = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("credential");
    let raised = super::password::PasswordPolicy::with_upgrade_target(
        super::password::ARGON2_MEMORY_KIB * 2,
        3,
        1,
    )
    .expect("raised policy");
    // A plain verification carries no prepared replacement, so it cannot be
    // used to mutate the credential.
    let verified = credential
        .verify(BOOTSTRAP_PASSWORD, &raised)
        .expect("verify")
        .expect("verified");
    assert!(!verified.needs_upgrade());
    let error = store
        .apply_verified_password_upgrade(&verified)
        .expect_err("unprepared upgrade must fail");
    assert!(matches!(error, AccountsError::InvalidInput(_)));
    let unchanged = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("credential");
    assert!(unchanged.matches(&credential));
}

#[test]
fn credential_upgrade_audit_failure_rolls_back_the_update() {
    let root = TestRoot::create("credential-upgrade-audit");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let record = store
        .bootstrap_first_account(&bootstrap_account("ada@example.test"))
        .expect("bootstrap");
    let credential = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("credential");
    let raised = super::password::PasswordPolicy::with_upgrade_target(
        super::password::ARGON2_MEMORY_KIB * 2,
        3,
        1,
    )
    .expect("raised policy");
    let verified = credential
        .verify_and_prepare_upgrade(BOOTSTRAP_PASSWORD, &raised)
        .expect("verify")
        .expect("verified");
    store
        .connection_for_test()
        .execute_batch(
            "CREATE TRIGGER forced_audit_failure BEFORE INSERT ON accounts_audit_events \
             BEGIN SELECT RAISE(ABORT, 'forced audit failure'); END;",
        )
        .expect("install trigger");
    let error = store
        .apply_verified_password_upgrade(&verified)
        .expect_err("audit failure must fail the mutation");
    assert!(matches!(error, AccountsError::AuditFailure));
    let unchanged = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("credential");
    assert!(unchanged.matches(&credential));
}

#[test]
fn credential_upgrade_rejects_disabled_account_and_revoked_credential() {
    let root = TestRoot::create("credential-upgrade-state");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let record = store
        .bootstrap_first_account(&bootstrap_account("ada@example.test"))
        .expect("bootstrap");
    let credential = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("credential");
    let raised = super::password::PasswordPolicy::with_upgrade_target(
        super::password::ARGON2_MEMORY_KIB * 2,
        3,
        1,
    )
    .expect("raised policy");
    let verified = credential
        .verify_and_prepare_upgrade(BOOTSTRAP_PASSWORD, &raised)
        .expect("verify")
        .expect("verified");

    raw(&store, "UPDATE users SET status = 'disabled'");
    let disabled = store
        .apply_verified_password_upgrade(&verified)
        .expect_err("disabled account must not upgrade");
    assert!(matches!(disabled, AccountsError::AccountUnavailable));

    raw(
        &store,
        "UPDATE users SET status = 'active'; \
         UPDATE user_credentials SET revoked_at = '2030-01-01T00:00:00Z'",
    );
    let revoked = store
        .apply_verified_password_upgrade(&verified)
        .expect_err("revoked credential must not upgrade");
    assert!(matches!(revoked, AccountsError::CredentialChanged));
}

#[test]
fn dummy_credentials_cannot_become_account_credentials() {
    let root = TestRoot::create("credential-origin");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let dummy = super::password::PasswordPolicy::approved()
        .dummy_credential()
        .expect("dummy");
    let error = store
        .bootstrap_first_account(&super::store::NewBootstrapAccount::new(
            super::email::EmailIdentifier::parse("dummy@example.test").expect("email"),
            "Dummy User",
            None,
            dummy,
        ))
        .expect_err("dummy credential must not bootstrap");
    assert!(matches!(error, AccountsError::InvalidInput(_)));
    let users: i64 = store
        .connection_for_test()
        .query_row("SELECT count(*) FROM users", [], |row| row.get(0))
        .expect("count");
    assert_eq!(users, 0);
}

#[test]
fn credential_records_redact_material_in_nested_debug() {
    let root = TestRoot::create("credential-redaction");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let record = store
        .bootstrap_first_account(&bootstrap_account("ada@example.test"))
        .expect("bootstrap");
    let credential = store
        .active_password_credential(&record.user_id)
        .expect("read")
        .expect("credential");
    let verified = credential
        .verify(
            BOOTSTRAP_PASSWORD,
            &super::password::PasswordPolicy::approved(),
        )
        .expect("verify")
        .expect("verified");
    for rendered in [
        format!("{credential:?}"),
        format!("{credential:#?}"),
        format!("{:?}", vec![&credential]),
        format!("{:#?}", Some(vec![&verified])),
    ] {
        assert!(!rendered.contains("$argon2"), "PHC leaked: {rendered}");
        assert!(!rendered.contains(BOOTSTRAP_PASSWORD));
        assert!(rendered.contains("redacted"));
    }
}

#[test]
fn prior_approved_schema_database_opens_after_extraction() {
    let root = TestRoot::create("prior-schema");
    let path = root.path().join(super::schema::ACCOUNTS_DB_FILENAME);
    {
        let connection = Connection::open(&path).expect("create raw database");
        connection
            .execute_batch(super::schema::SCHEMA_V1)
            .expect("apply approved version 1 DDL");
        connection
            .pragma_update(
                None,
                "application_id",
                super::schema::ACCOUNTS_APPLICATION_ID,
            )
            .expect("set application id");
        connection
            .pragma_update(None, "user_version", super::schema::ACCOUNTS_SCHEMA_VERSION)
            .expect("set schema version");
        connection
            .execute_batch(&format!(
                "INSERT INTO users(user_id, principal_id, email, full_name, status, created_at, updated_at) \
                 VALUES ('user-prior', 'human:user-prior', 'prior@example.test', 'Prior User', 'active', '{T1}', '{T1}')"
            ))
            .expect("seed prior row");
    }

    let store = AccountsStore::open(root.path()).expect("open prior approved schema");
    assert_eq!(
        store.schema_version().expect("version"),
        super::schema::ACCOUNTS_SCHEMA_VERSION
    );
    assert_eq!(
        store.application_id().expect("application id"),
        super::schema::ACCOUNTS_APPLICATION_ID
    );
    let user = store.user("user-prior").expect("read").expect("prior user");
    assert_eq!(user.email, "prior@example.test");
}

#[test]
fn normalized_email_lookup_query_plan_is_recorded() {
    let root = TestRoot::create("email-plan");
    let store = AccountsStore::initialize(root.path()).expect("initialize");
    let sql = format!(
        "SELECT {} FROM users ORDER BY user_id",
        super::store::USER_COLUMNS
    );
    let mut statement = store
        .connection_for_test()
        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
        .expect("prepare plan");
    let plan: Vec<String> = statement
        .query_map([], |row| row.get(3))
        .expect("run plan")
        .map(|row| row.expect("plan row"))
        .collect();
    for detail in &plan {
        println!("PLAN-03B-01 plan={detail}");
    }
    // Recorded limitation: schema version 1 has no expression index over the
    // normalized email form, so the authoritative lookup scans users. The
    // scan is bounded by the deployment account count.
    assert!(
        plan.iter().any(|detail| detail.contains("users")),
        "the lookup must be planned against users: {plan:?}"
    );
}
