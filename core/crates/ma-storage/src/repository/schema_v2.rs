use rusqlite::{Connection, TransactionBehavior};

use super::audit::AuditEvent;
use super::identity::RepositoryIdentityRecord;
use super::{validate_utc_timestamp, RepositoryError};

/// Progress markers for rollback tests. A hook can only inject a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InitStep {
    SchemaCreated,
    IdentityInserted,
    AuditInserted,
    VersionSet,
}

/// Creates the isolated operational schema v2 in a fresh database.
///
/// The mandatory `repository.created` audit is derived here from the exact
/// identity being initialized, so callers cannot substitute audit material.
/// The schema, indexes, triggers, singleton identity, creation audit and
/// `PRAGMA user_version=2` commit atomically. Any failure rolls the whole
/// initialization back. An existing database is never adopted or modified.
pub(crate) fn initialize_operational_v2(
    conn: &mut Connection,
    record: &RepositoryIdentityRecord,
) -> Result<(), RepositoryError> {
    initialize_inner(conn, record, &mut |_| Ok(()))
}

/// Test-only entry point. The hook can only inject a failure, never skip a
/// step or bypass validation, and it does not exist in production builds.
#[cfg(test)]
pub(super) fn initialize_with_hook(
    conn: &mut Connection,
    record: &RepositoryIdentityRecord,
    hook: &mut dyn FnMut(InitStep) -> Result<(), RepositoryError>,
) -> Result<(), RepositoryError> {
    initialize_inner(conn, record, hook)
}

fn initialize_inner(
    conn: &mut Connection,
    record: &RepositoryIdentityRecord,
    hook: &mut dyn FnMut(InitStep) -> Result<(), RepositoryError>,
) -> Result<(), RepositoryError> {
    // Connection PRAGMAs stay outside the transaction.
    conn.execute_batch(
        "PRAGMA foreign_keys=ON; \
         PRAGMA recursive_triggers=ON; \
         PRAGMA busy_timeout=5000;",
    )?;

    // BEGIN IMMEDIATE serializes fresh initialization against other writers.
    // Every freshness check runs inside it, so a competing initializer cannot
    // interleave between the check and the DDL.
    let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

    let version: i64 = transaction.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version != 0 {
        return Err(RepositoryError::UnsupportedSchemaVersion(version));
    }
    // GLOB has no wildcard for '_', so a lookalike such as sqliteXexisting is
    // not mistaken for an internal object the way `NOT LIKE 'sqlite_%'` is.
    let existing: i64 = transaction.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE name NOT GLOB 'sqlite_*'",
        [],
        |row| row.get(0),
    )?;
    if existing != 0 {
        return Err(RepositoryError::ExistingDatabase);
    }

    let creation = AuditEvent::repository_created(record, record.created_at())?;
    validate_utc_timestamp(&transaction, record.created_at(), "created_at")?;
    validate_utc_timestamp(&transaction, creation.occurred_at(), "occurred_at")?;

    transaction.execute_batch(&schema_sql())?;
    hook(InitStep::SchemaCreated)?;
    record.insert(&transaction)?;
    hook(InitStep::IdentityInserted)?;
    creation.insert(&transaction)?;
    hook(InitStep::AuditInserted)?;
    transaction.execute("PRAGMA user_version = 2", [])?;
    hook(InitStep::VersionSet)?;
    transaction.commit()?;
    Ok(())
}

/// The exact v2 foundation schema. Only the two approved tables exist here.
pub(super) fn schema_sql() -> String {
    let repository_id = canonical_uuid7("repository_id");
    let workspace_id = canonical_uuid7("workspace_id");
    let owner_id = required_identifier("owner_id");
    let created_at = canonical_timestamp("created_at");
    let audit_id = required_identifier("audit_id");
    let occurred_at = canonical_timestamp("occurred_at");
    let event_type = nonblank("event_type");
    let request_id = required_identifier("request_id");
    let operation_id = optional_identifier("operation_id");
    let actor_user_id = optional_identifier("actor_user_id");
    let actor_principal_id = optional_identifier("actor_principal_id");
    let integration_id = optional_identifier("integration_id");
    let target_kind = nonblank("target_kind");
    let target_id = required_identifier("target_id");

    format!(
        r#"
CREATE TABLE repository_identity(
    singleton_id INTEGER PRIMARY KEY CHECK(singleton_id = 1),
    repository_id TEXT NOT NULL UNIQUE CHECK({repository_id}),
    workspace_id TEXT NOT NULL UNIQUE CHECK({workspace_id}),
    repository_kind TEXT NOT NULL CHECK(repository_kind = 'user'),
    owner_id TEXT NOT NULL CHECK({owner_id}),
    root_ref TEXT NOT NULL CHECK(root_ref = 'repositories/' || repository_id),
    database_ref TEXT NOT NULL
        CHECK(database_ref = root_ref || '/.state/repository.sqlite3'),
    layout_version INTEGER NOT NULL CHECK(layout_version = 2),
    created_at TEXT NOT NULL CHECK({created_at}),
    CHECK(repository_id <> workspace_id)
) STRICT;

CREATE TABLE audit_events(
    audit_id TEXT PRIMARY KEY NOT NULL CHECK({audit_id}),
    occurred_at TEXT NOT NULL CHECK({occurred_at}),
    event_type TEXT NOT NULL CHECK({event_type}),
    request_id TEXT NOT NULL CHECK({request_id}),
    operation_id TEXT CHECK({operation_id}),
    actor_user_id TEXT CHECK({actor_user_id}),
    actor_principal_id TEXT CHECK({actor_principal_id}),
    integration_id TEXT CHECK({integration_id}),
    target_kind TEXT NOT NULL CHECK({target_kind}),
    target_id TEXT NOT NULL CHECK({target_id}),
    result TEXT NOT NULL CHECK(result IN ('success', 'denied', 'failed')),
    details TEXT NOT NULL
        CHECK(json_valid(details) AND json_type(details) = 'object')
) STRICT;

CREATE INDEX ix_repository_audit_occurred ON audit_events(occurred_at, audit_id);
CREATE INDEX ix_repository_audit_request ON audit_events(request_id);
CREATE INDEX ix_repository_audit_operation ON audit_events(operation_id)
    WHERE operation_id IS NOT NULL;
CREATE INDEX ix_repository_audit_actor ON audit_events(actor_user_id, occurred_at);
CREATE INDEX ix_repository_audit_target ON audit_events(target_kind, target_id, occurred_at);

CREATE TRIGGER repository_identity_no_update
BEFORE UPDATE ON repository_identity
BEGIN
    SELECT RAISE(ABORT, 'repository_identity is immutable');
END;

CREATE TRIGGER repository_identity_no_delete
BEFORE DELETE ON repository_identity
BEGIN
    SELECT RAISE(ABORT, 'repository_identity is immutable');
END;

CREATE TRIGGER repository_identity_no_reinsert
BEFORE INSERT ON repository_identity
WHEN EXISTS(SELECT 1 FROM repository_identity)
BEGIN
    SELECT RAISE(ABORT, 'repository_identity already exists');
END;

CREATE TRIGGER repository_audit_no_update
BEFORE UPDATE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit_events is append-only');
END;

CREATE TRIGGER repository_audit_no_delete
BEFORE DELETE ON audit_events
BEGIN
    SELECT RAISE(ABORT, 'audit_events is append-only');
END;

CREATE TRIGGER repository_audit_no_replace
BEFORE INSERT ON audit_events
WHEN EXISTS(SELECT 1 FROM audit_events WHERE audit_id = NEW.audit_id)
BEGIN
    SELECT RAISE(ABORT, 'audit_events is append-only');
END;

CREATE TRIGGER repository_creation_audit_is_bound
BEFORE INSERT ON audit_events
WHEN NEW.event_type = 'repository.created'
    AND NOT EXISTS(
        SELECT 1 FROM repository_identity
        WHERE repository_id = NEW.target_id
          AND NEW.target_kind = 'repository'
          AND owner_id = NEW.actor_user_id
          AND NEW.result = 'success'
          AND json_extract(NEW.details, '$.repository_id') = repository_id
          AND json_extract(NEW.details, '$.workspace_id') = workspace_id
          AND json_extract(NEW.details, '$.layout_version') = layout_version
    )
BEGIN
    SELECT RAISE(ABORT, 'repository.created audit must match the repository identity');
END;
"#,
    )
}

/// Canonical lowercase UUIDv7. GLOB is case sensitive but ignores a trailing
/// NUL, so the byte-level NUL guard is explicit.
fn canonical_uuid7(column: &str) -> String {
    format!("{column} GLOB '{UUID7_GLOB}' AND {}", nul_free(column))
}

/// Nonempty, NUL-free text. `length()` stops at a NUL, so the byte form is
/// inspected instead.
fn required_identifier(column: &str) -> String {
    format!("length({column}) > 0 AND {}", nul_free(column))
}

/// NULL, or nonempty and NUL-free text.
fn optional_identifier(column: &str) -> String {
    format!(
        "{column} IS NULL OR (length({column}) > 0 AND {})",
        nul_free(column)
    )
}

/// Nonblank and NUL-free text.
///
/// Whitespace policy. A value must contain at least one character outside the
/// ASCII whitespace set TAB, LF, VT, FF, CR and SPACE. Empty and
/// whitespace-only values are rejected, including mixed combinations.
/// SQLite's one-argument `trim()` removes spaces only, so the full character
/// set is passed explicitly. Non-ASCII whitespace such as NBSP is a normal
/// character here. NUL is rejected separately.
fn nonblank(column: &str) -> String {
    format!(
        "length(trim({column}, char(9) || char(10) || char(11) || char(12) || char(13) || char(32))) > 0 \
         AND {}",
        nul_free(column)
    )
}

fn nul_free(column: &str) -> String {
    format!("instr(CAST({column} AS BLOB), X'00') = 0")
}

/// Exact 20-character shape, real calendar value and a NULL-safe SQLite
/// round-trip. `IS` is used so a NULL `strftime` result fails the check.
fn canonical_timestamp(column: &str) -> String {
    format!(
        "{} AND {column} GLOB '{TIMESTAMP_GLOB}' \
         AND strftime('%Y-%m-%dT%H:%M:%SZ', {column}, '+0 seconds') IS {column}",
        nul_free(column)
    )
}

/// Lowercase UUIDv7 shape. GLOB is case sensitive, so uppercase is rejected.
const UUID7_GLOB: &str = "[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]\
-[0-9a-f][0-9a-f][0-9a-f][0-9a-f]\
-7[0-9a-f][0-9a-f][0-9a-f]\
-[89ab][0-9a-f][0-9a-f][0-9a-f]\
-[0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f]";

const TIMESTAMP_GLOB: &str =
    "[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]T[0-9][0-9]:[0-9][0-9]:[0-9][0-9]Z";
