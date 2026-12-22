//! Accounts migration and data-preservation acceptance tests (ACC-004,
//! ACC-042) through the public accounts API.
//!
//! ACC-005 to ACC-007 and the inconsistent-schema case run as unit tests in
//! `src/accounts/tests.rs`, where the version ladder and rollback can be
//! driven directly.

use crate::test_support::TestRoot;
use crate::{
    AccountsStore, AuditContext, AuditDetailField, AuditDetails, NewUser, ACCOUNTS_SCHEMA_VERSION,
};

fn fixture_user() -> NewUser {
    NewUser {
        user_id: "user-fixture".to_owned(),
        principal_id: "human:fixture".to_owned(),
        email: "fixture@example.test".to_owned(),
        full_name: "Fixture User".to_owned(),
        display_name: Some("Fixture".to_owned()),
        status: "active".to_owned(),
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    }
}

fn fixture_audit() -> AuditContext {
    AuditContext {
        audit_id: "audit-fixture".to_owned(),
        occurred_at: "2026-01-01T00:00:00Z".to_owned(),
        request_id: "request-fixture".to_owned(),
        actor_user_id: Some("user-fixture".to_owned()),
        actor_principal_id: Some("human:fixture".to_owned()),
        org_id: None,
        team_id: None,
        details: AuditDetails::empty()
            .try_with(AuditDetailField::Actor, "user-fixture")
            .expect("details"),
    }
}

#[test]
fn reopen_preserves_existing_fixture_data() {
    let root = TestRoot::create("preserve");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(&fixture_user(), &fixture_audit())
        .expect("create fixture user");
    drop(store);

    let mut reopened = AccountsStore::open(root.path()).expect("reopen");
    reopened.migrate().expect("migrate is a no-op at version 1");
    assert_eq!(
        reopened.schema_version().expect("version"),
        ACCOUNTS_SCHEMA_VERSION
    );
    let user = reopened
        .user("user-fixture")
        .expect("read user")
        .expect("user exists");
    assert_eq!(user.email, "fixture@example.test");
    assert_eq!(user.status, "active");
    let audit = reopened
        .audit_event("audit-fixture")
        .expect("read audit")
        .expect("audit exists");
    assert_eq!(audit.target_id, "user-fixture");
    assert_eq!(audit.details, "{\"actor\":\"user-fixture\"}");
    drop(reopened);
}

#[test]
fn repeated_open_close_cycles_are_stable() {
    let root = TestRoot::create("cycles");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(&fixture_user(), &fixture_audit())
        .expect("create fixture user");
    drop(store);
    for _ in 0..3 {
        let store = AccountsStore::open(root.path()).expect("reopen");
        assert_eq!(store.table_names().expect("tables").len(), 14);
        assert!(store.user("user-fixture").expect("user").is_some());
        drop(store);
    }
}
