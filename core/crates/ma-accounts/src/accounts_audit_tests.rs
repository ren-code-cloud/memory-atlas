//! Accounts audit acceptance tests (ACC-035, ACC-036, ACC-038) through the
//! public API.
//!
//! ACC-037, raw non-object detail rejection and duplicate-audit rollback at
//! the SQL layer also run as unit tests in `src/accounts/tests.rs`.

use crate::test_support::TestRoot;
use crate::{AccountsError, AccountsStore, AuditContext, AuditDetailField, AuditDetails, NewUser};

fn user(id: &str) -> NewUser {
    NewUser {
        user_id: id.to_owned(),
        principal_id: format!("human:{id}"),
        email: format!("{id}@example.test"),
        full_name: format!("Name {id}"),
        display_name: None,
        status: "active".to_owned(),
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
fn mutation_and_mandatory_audit_commit_together() {
    let root = TestRoot::create("commit");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(&user("user-1"), &audit("audit-1", "user-1"))
        .expect("create user with audit");
    assert!(store.user("user-1").expect("user").is_some());
    let stored = store
        .audit_event("audit-1")
        .expect("audit read")
        .expect("audit exists");
    assert_eq!(stored.target_kind, "user");
    assert_eq!(stored.target_id, "user-1");
    assert_eq!(stored.result, "success");
    assert_eq!(stored.details, "{}");
    drop(store);
}

#[test]
fn audit_r1_06_duplicate_audit_id_rolls_back_the_user_mutation() {
    let root = TestRoot::create("rollback");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(&user("user-1"), &audit("audit-shared", "user-1"))
        .expect("first user");
    let error = store
        .create_user_with_audit(&user("user-2"), &audit("audit-shared", "user-2"))
        .expect_err("duplicate audit id must fail the transaction");
    assert!(
        matches!(error, AccountsError::ConstraintViolation(_)),
        "got {error:?}"
    );
    assert!(
        store.user("user-2").expect("read").is_none(),
        "the user insert must roll back with the audit failure"
    );
    assert!(store.user("user-1").expect("read").is_some());
    drop(store);
}

#[test]
fn audit_details_are_bounded_and_object_shaped() {
    let details = AuditDetails::empty()
        .try_with(AuditDetailField::Actor, "user-1")
        .expect("actor detail")
        .try_with(AuditDetailField::Reason, "fixture")
        .expect("reason detail");
    let oversized = AuditDetails::empty().try_with(AuditDetailField::Actor, "x".repeat(257));
    assert!(matches!(oversized, Err(AccountsError::InvalidInput(_))));
    let duplicate = AuditDetails::empty()
        .try_with(AuditDetailField::Actor, "user-1")
        .expect("first")
        .try_with(AuditDetailField::Actor, "user-2");
    assert!(matches!(duplicate, Err(AccountsError::InvalidInput(_))));
    let empty = AuditDetails::empty().try_with(AuditDetailField::Actor, "");
    assert!(matches!(empty, Err(AccountsError::InvalidInput(_))));

    let root = TestRoot::create("details");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    let mut event = audit("audit-1", "user-1");
    event.details = details;
    store
        .create_user_with_audit(&user("user-1"), &event)
        .expect("create with details");
    let stored = store.audit_event("audit-1").expect("read").expect("exists");
    assert_eq!(
        stored.details,
        "{\"actor\":\"user-1\",\"reason\":\"fixture\"}"
    );
    drop(store);
}

#[test]
fn audit_r1_01_audit_target_matches_the_created_user() {
    let root = TestRoot::create("r1-target");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(&user("user-1"), &audit("audit-1", "user-1"))
        .expect("create user with audit");
    let stored = store
        .audit_event("audit-1")
        .expect("audit read")
        .expect("audit exists");
    assert_eq!(stored.event_type, "user.created");
    assert_eq!(stored.target_kind, "user");
    assert_eq!(stored.target_id, "user-1");
    assert_eq!(stored.result, "success");
    assert_eq!(stored.actor_user_id.as_deref(), Some("user-1"));
}

#[test]
fn audit_r1_07_no_orphan_audit_event_after_failed_user_creation() {
    let root = TestRoot::create("r1-orphan");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");
    store
        .create_user_with_audit(&user("user-1"), &audit("audit-1", "user-1"))
        .expect("first user");

    let mut second = user("user-2");
    second.email = "user-1@example.test".to_owned();
    let error = store
        .create_user_with_audit(&second, &audit("audit-2", "user-2"))
        .expect_err("duplicate email must fail the transaction");
    assert!(
        matches!(error, AccountsError::ConstraintViolation(_)),
        "got {error:?}"
    );
    assert!(store.user("user-2").expect("read").is_none());
    assert!(
        store.audit_event("audit-2").expect("audit read").is_none(),
        "the audit row must roll back with the failed user insert"
    );
}

#[test]
fn audit_r1_08_contextual_details_cannot_override_authoritative_fields() {
    let root = TestRoot::create("r1-details");
    let mut store = AccountsStore::initialize(root.path()).expect("initialize");

    let mut conflicting = audit("audit-1", "user-1");
    conflicting.details = AuditDetails::empty()
        .try_with(AuditDetailField::Actor, "user-2")
        .expect("detail");
    let error = store
        .create_user_with_audit(&user("user-1"), &conflicting)
        .expect_err("contradicting actor detail must be rejected");
    assert!(
        matches!(error, AccountsError::InvalidInput(_)),
        "got {error:?}"
    );
    assert!(store.user("user-1").expect("read").is_none());
    assert!(store.audit_event("audit-1").expect("audit read").is_none());

    let mut matching = audit("audit-2", "user-1");
    matching.details = AuditDetails::empty()
        .try_with(AuditDetailField::Actor, "user-1")
        .expect("detail");
    store
        .create_user_with_audit(&user("user-1"), &matching)
        .expect("matching actor detail is accepted");
    let stored = store
        .audit_event("audit-2")
        .expect("audit read")
        .expect("audit exists");
    assert_eq!(stored.details, "{\"actor\":\"user-1\"}");
}
