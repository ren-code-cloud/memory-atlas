//! Accounts constraint acceptance tests reachable through the public API
//! (ACC-011, ACC-012, ACC-013 and empty-identifier negatives).
//!
//! Table constraints that need raw fixture graphs (ACC-014 to ACC-034) run
//! as unit tests in `src/accounts/tests.rs`.

use crate::test_support::TestRoot;
use crate::{AccountsError, AccountsStore, AuditContext, AuditDetails, NewUser};

fn user(id: &str, principal: &str, email: &str, status: &str) -> NewUser {
    NewUser {
        user_id: id.to_owned(),
        principal_id: principal.to_owned(),
        email: email.to_owned(),
        full_name: format!("Name {id}"),
        display_name: None,
        status: status.to_owned(),
        created_at: "2026-01-01T00:00:00Z".to_owned(),
        updated_at: "2026-01-01T00:00:00Z".to_owned(),
    }
}

fn audit(id: &str, actor: &str) -> AuditContext {
    AuditContext {
        audit_id: id.to_owned(),
        occurred_at: "2026-01-01T00:00:00Z".to_owned(),
        request_id: format!("request-{id}"),
        actor_user_id: Some(actor.to_owned()),
        actor_principal_id: None,
        org_id: None,
        team_id: None,
        details: AuditDetails::empty(),
    }
}

#[test]
fn duplicate_normalized_user_email_is_rejected() {
    let root = TestRoot::create("email");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(
            &user("user-1", "human:user-1", "same@example.test", "active"),
            &audit("audit-1", "user-1"),
        )
        .expect("first user");
    let error = store
        .create_user_with_audit(
            &user("user-2", "human:user-2", "same@example.test", "active"),
            &audit("audit-2", "user-2"),
        )
        .expect_err("duplicate email must fail");
    assert!(
        matches!(error, AccountsError::ConstraintViolation(_)),
        "got {error:?}"
    );
    assert!(store.user("user-2").expect("read").is_none());
    assert!(store.audit_event("audit-2").expect("audit").is_none());
    drop(store);
}

#[test]
fn duplicate_human_principal_identity_is_rejected() {
    let root = TestRoot::create("principal");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(
            &user("user-1", "human:shared", "one@example.test", "active"),
            &audit("audit-1", "user-1"),
        )
        .expect("first user");
    let error = store
        .create_user_with_audit(
            &user("user-2", "human:shared", "two@example.test", "active"),
            &audit("audit-2", "user-2"),
        )
        .expect_err("duplicate principal must fail");
    assert!(
        matches!(error, AccountsError::ConstraintViolation(_)),
        "got {error:?}"
    );
    drop(store);
}

#[test]
fn invalid_account_status_is_rejected() {
    let root = TestRoot::create("status");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let error = store
        .create_user_with_audit(
            &user("user-1", "human:user-1", "one@example.test", "retired"),
            &audit("audit-1", "user-1"),
        )
        .expect_err("invalid status must fail");
    assert!(
        matches!(error, AccountsError::ConstraintViolation(_)),
        "got {error:?}"
    );
    drop(store);
}

#[test]
fn empty_user_identifiers_are_rejected() {
    let root = TestRoot::create("empty");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let cases = [
        user("", "human:user-1", "one@example.test", "active"),
        user("user-1", "", "one@example.test", "active"),
        user("user-1", "human:user-1", "", "active"),
        NewUser {
            full_name: "   ".to_owned(),
            ..user("user-1", "human:user-1", "one@example.test", "active")
        },
    ];
    for (index, case) in cases.iter().enumerate() {
        let error = store
            .create_user_with_audit(case, &audit(&format!("audit-{index}"), "user-1"))
            .expect_err("empty value must fail");
        assert!(
            matches!(error, AccountsError::ConstraintViolation(_)),
            "case {index}: got {error:?}"
        );
    }
    assert!(store.user("user-1").expect("read").is_none());
    drop(store);
}

#[test]
fn user_roundtrip_returns_the_stored_row() {
    let root = TestRoot::create("roundtrip");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(
            &user("user-1", "human:user-1", "one@example.test", "active"),
            &audit("audit-1", "user-1"),
        )
        .expect("create user");
    let stored = store.user("user-1").expect("read").expect("exists");
    assert_eq!(stored.user_id, "user-1");
    assert_eq!(stored.principal_id, "human:user-1");
    assert_eq!(stored.email, "one@example.test");
    assert_eq!(stored.status, "active");
    assert_eq!(stored.created_at, "2026-01-01T00:00:00Z");
    drop(store);
}
