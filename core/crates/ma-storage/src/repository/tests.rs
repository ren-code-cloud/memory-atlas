//! Permanent isolated fixture tests for the operational v2 foundation.
//!
//! Every test uses a private in-memory or uniquely owned temporary SQLite
//! database. No production root, database or credential is touched.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use ma_identity::{
    BootstrapRequest, DeploymentRoot, PasswordAuthority, PersonalRepositoryResolution,
    VerifiedRepositoryBinding, DEPLOYMENT_AUDIENCE_ENV, DEPLOYMENT_ROOT_ENV,
};
use rusqlite::{params, Connection};
use sha2::{Digest, Sha256};

use super::audit::{append_audit, AuditEvent};
use super::compatibility::{classify_schema, SchemaCompatibility};
use super::identity::{read_repository_identity, RepositoryIdentityRecord};
use super::opening::{
    open_existing_repository, open_with_hook, sanitize_database_error, OpenedRepository,
};
use super::paths::{
    validate_reference_component, validate_repository_paths, verified_chain, Expected,
    PathValidationError,
};
use super::schema_v2::{initialize_operational_v2, initialize_with_hook, schema_sql, InitStep};
use super::verification::verify_repository_identity;
use super::writer_lock::{acquire_repository_writer_lock, acquire_with_hook};
use super::RepositoryError;
use super::RepositoryWriterLock;
use super::ValidatedRepositoryPaths;
use crate::ids::new_uuid7;
use crate::operational::{NewUser, OperationalStore, SCHEMA_V1};

const CREATED: &str = "2026-12-18T12:00:00Z";
const AUDITED: &str = "2026-12-18T12:00:01Z";

fn valid_record() -> RepositoryIdentityRecord {
    RepositoryIdentityRecord::new(&new_uuid7(), &new_uuid7(), "user-01", CREATED)
        .expect("valid identity")
}

fn fresh() -> (Connection, RepositoryIdentityRecord) {
    let conn = Connection::open_in_memory().expect("open in memory");
    (conn, valid_record())
}

fn initialized() -> Connection {
    let (mut conn, record) = fresh();
    initialize_operational_v2(&mut conn, &record).expect("initialize v2");
    conn
}

fn schema_only() -> Connection {
    let conn = Connection::open_in_memory().expect("open in memory");
    conn.execute_batch(&schema_sql()).expect("v2 schema");
    conn
}

fn object_names(conn: &Connection, kind: &str) -> Vec<String> {
    // GLOB, not LIKE: an underscore is a wildcard in LIKE but literal in GLOB.
    let mut statement = conn
        .prepare(
            "SELECT name FROM sqlite_master \
             WHERE type = ?1 AND name NOT GLOB 'sqlite_*' ORDER BY name",
        )
        .expect("prepare names");
    statement
        .query_map([kind], |row| row.get::<_, String>(0))
        .expect("query names")
        .map(|entry| entry.expect("name"))
        .collect()
}

fn user_version(conn: &Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version")
}

fn identity_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM repository_identity", [], |row| {
        row.get(0)
    })
    .expect("identity count")
}

fn audit_count(conn: &Connection) -> i64 {
    conn.query_row("SELECT COUNT(*) FROM audit_events", [], |row| row.get(0))
        .expect("audit count")
}

fn identity_values(conn: &Connection) -> (String, String, String, i64) {
    conn.query_row(
        "SELECT repository_id, workspace_id, owner_id, layout_version \
         FROM repository_identity",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )
    .expect("identity values")
}

#[allow(clippy::too_many_arguments)]
fn insert_identity(
    conn: &Connection,
    singleton_id: i64,
    repository_id: &str,
    workspace_id: &str,
    kind: &str,
    owner_id: &str,
    root_ref: &str,
    database_ref: &str,
    layout_version: i64,
    created_at: &str,
) -> rusqlite::Result<usize> {
    conn.execute(
        "INSERT INTO repository_identity(
             singleton_id, repository_id, workspace_id, repository_kind,
             owner_id, root_ref, database_ref, layout_version, created_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            singleton_id,
            repository_id,
            workspace_id,
            kind,
            owner_id,
            root_ref,
            database_ref,
            layout_version,
            created_at,
        ],
    )
}

fn insert_valid_identity(conn: &Connection, singleton_id: i64) -> rusqlite::Result<usize> {
    let (repository_id, workspace_id) = (new_uuid7(), new_uuid7());
    let root_ref = format!("repositories/{repository_id}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");
    insert_identity(
        conn,
        singleton_id,
        &repository_id,
        &workspace_id,
        "user",
        "user-01",
        &root_ref,
        &database_ref,
        2,
        CREATED,
    )
}

/// One raw audit row with explicit fields. Defaults are valid so a test can
/// override exactly one field and prove the database rejects it.
struct RawAudit<'a> {
    audit_id: &'a str,
    occurred_at: &'a str,
    event_type: &'a str,
    request_id: &'a str,
    operation_id: Option<&'a str>,
    actor_user_id: Option<&'a str>,
    actor_principal_id: Option<&'a str>,
    integration_id: Option<&'a str>,
    target_kind: &'a str,
    target_id: &'a str,
    result: &'a str,
    details: &'a str,
}

impl<'a> RawAudit<'a> {
    fn valid(audit_id: &'a str) -> Self {
        Self {
            audit_id,
            occurred_at: AUDITED,
            event_type: "test.event",
            request_id: "request-1",
            operation_id: None,
            actor_user_id: None,
            actor_principal_id: None,
            integration_id: None,
            target_kind: "target",
            target_id: "target-1",
            result: "success",
            details: "{}",
        }
    }

    fn insert(&self, conn: &Connection) -> rusqlite::Result<usize> {
        conn.execute(
            "INSERT INTO audit_events(
                 audit_id, occurred_at, event_type, request_id, operation_id,
                 actor_user_id, actor_principal_id, integration_id,
                 target_kind, target_id, result, details
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                self.audit_id,
                self.occurred_at,
                self.event_type,
                self.request_id,
                self.operation_id,
                self.actor_user_id,
                self.actor_principal_id,
                self.integration_id,
                self.target_kind,
                self.target_id,
                self.result,
                self.details,
            ],
        )
    }
}

fn creation_details(repository_id: &str, workspace_id: &str, layout_version: i64) -> String {
    serde_json::json!({
        "repository_id": repository_id,
        "workspace_id": workspace_id,
        "layout_version": layout_version,
    })
    .to_string()
}

#[test]
fn a01_fresh_initialization_sets_schema_version_two() {
    let conn = initialized();

    assert_eq!(user_version(&conn), 2);
    assert_eq!(
        object_names(&conn, "table"),
        vec!["audit_events", "repository_identity"]
    );
    assert_eq!(identity_count(&conn), 1);
    assert_eq!(audit_count(&conn), 1);
}

#[test]
fn a02_schema_has_exact_tables_indexes_and_triggers() {
    let conn = initialized();

    assert_eq!(
        object_names(&conn, "table"),
        vec!["audit_events", "repository_identity"]
    );
    assert_eq!(
        object_names(&conn, "index"),
        vec![
            "ix_repository_audit_actor",
            "ix_repository_audit_occurred",
            "ix_repository_audit_operation",
            "ix_repository_audit_request",
            "ix_repository_audit_target",
        ]
    );
    assert_eq!(
        object_names(&conn, "trigger"),
        vec![
            "repository_audit_no_delete",
            "repository_audit_no_replace",
            "repository_audit_no_update",
            "repository_creation_audit_is_bound",
            "repository_identity_no_delete",
            "repository_identity_no_reinsert",
            "repository_identity_no_update",
        ]
    );

    for table in ["repository_identity", "audit_events"] {
        let strict: i64 = conn
            .query_row(
                "SELECT strict FROM pragma_table_list WHERE name = ?1",
                [table],
                |row| row.get(0),
            )
            .expect("strict flag");
        assert_eq!(strict, 1, "{table} must be STRICT");
    }
}

#[test]
fn a03_singleton_is_enforced() {
    let conn = schema_only();
    insert_valid_identity(&conn, 1).expect("first identity");

    assert!(insert_valid_identity(&conn, 2).is_err());
    assert_eq!(identity_count(&conn), 1);
}

#[test]
fn a03_required_columns_reject_null() {
    let columns = [
        "repository_id",
        "workspace_id",
        "repository_kind",
        "owner_id",
        "root_ref",
        "database_ref",
        "layout_version",
        "created_at",
    ];
    for column in columns {
        let conn = schema_only();
        let (repository_id, workspace_id) = (new_uuid7(), new_uuid7());
        let root_ref = format!("repositories/{repository_id}");
        let database_ref = format!("{root_ref}/.state/repository.sqlite3");
        let expression = |target: &str, placeholder: &str| {
            if target == column {
                "NULL".to_owned()
            } else {
                placeholder.to_owned()
            }
        };
        let sql = format!(
            "INSERT INTO repository_identity(
                 singleton_id, repository_id, workspace_id, repository_kind,
                 owner_id, root_ref, database_ref, layout_version, created_at
             ) VALUES (1, {}, {}, {}, {}, {}, {}, {}, {})",
            expression("repository_id", "?1"),
            expression("workspace_id", "?2"),
            expression("repository_kind", "?3"),
            expression("owner_id", "?4"),
            expression("root_ref", "?5"),
            expression("database_ref", "?6"),
            expression("layout_version", "?7"),
            expression("created_at", "?8"),
        );
        let kind = "user";
        let owner = "user-01";
        let layout = 2i64;
        let values: Vec<&dyn rusqlite::ToSql> = vec![
            &repository_id,
            &workspace_id,
            &kind,
            &owner,
            &root_ref,
            &database_ref,
            &layout,
            &CREATED,
        ];
        assert!(
            conn.execute(&sql, values.as_slice()).is_err(),
            "{column} must reject NULL"
        );
    }
}

#[test]
fn a04_rejects_noncanonical_identifiers() {
    let repository_id = new_uuid7();
    let workspace_id = new_uuid7();
    let uppercase = repository_id.to_uppercase();
    let version_four = format!("{}4{}", &repository_id[..14], &repository_id[15..]);
    let variant_c = format!("{}c{}", &repository_id[..19], &repository_id[20..]);
    let misplaced = repository_id.replacen('-', "_", 1);
    let short = &repository_id[..35];
    let non_hex = format!("g{}", &repository_id[1..]);

    for candidate in [
        uppercase.as_str(),
        version_four.as_str(),
        variant_c.as_str(),
        misplaced.as_str(),
        short,
        non_hex.as_str(),
    ] {
        let result = RepositoryIdentityRecord::new(candidate, &workspace_id, "user-01", CREATED);
        assert!(
            matches!(result, Err(RepositoryError::InvalidIdentity(_))),
            "{candidate:?} must be rejected"
        );
    }
}

#[test]
fn a04_rejects_equal_repository_and_workspace_ids() {
    let id = new_uuid7();
    let result = RepositoryIdentityRecord::new(&id, &id, "user-01", CREATED);
    assert!(matches!(result, Err(RepositoryError::InvalidIdentity(_))));
}

#[test]
fn a04_database_rejects_noncanonical_uuid_on_direct_insert() {
    let conn = schema_only();
    let base = new_uuid7();
    let workspace_id = new_uuid7();
    for candidate in [
        base.to_uppercase(),
        format!("{}4{}", &base[..14], &base[15..]),
        format!("{}c{}", &base[..19], &base[20..]),
        format!("{}x{}", &base[..8], &base[9..]),
    ] {
        let root_ref = format!("repositories/{candidate}");
        let database_ref = format!("{root_ref}/.state/repository.sqlite3");
        assert!(
            insert_identity(
                &conn,
                1,
                &candidate,
                &workspace_id,
                "user",
                "user-01",
                &root_ref,
                &database_ref,
                2,
                CREATED,
            )
            .is_err(),
            "{candidate:?} must be rejected by the schema"
        );
    }
}

#[test]
fn a05_rejects_invalid_kind_owner_reference_layout_and_timestamp() {
    for owner in ["", "user\u{0}1"] {
        let result = RepositoryIdentityRecord::new(&new_uuid7(), &new_uuid7(), owner, CREATED);
        assert!(
            matches!(result, Err(RepositoryError::InvalidIdentity(_))),
            "owner {owner:?} must be rejected"
        );
    }

    for timestamp in [
        "2026-12-18T12:00:00",
        "2026-12-18 12:00:00Z",
        "2026-02-30T12:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-12-18T24:00:00Z",
        "2026-12-18T12:60:00Z",
    ] {
        let result =
            RepositoryIdentityRecord::new(&new_uuid7(), &new_uuid7(), "user-01", timestamp);
        assert!(
            matches!(result, Err(RepositoryError::InvalidTimestamp(_))),
            "{timestamp:?} must be rejected"
        );
    }

    let conn = schema_only();
    let (repository_id, workspace_id) = (new_uuid7(), new_uuid7());
    let root_ref = format!("repositories/{repository_id}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");
    let wrong_root = format!("{root_ref}/nested");

    assert!(
        insert_identity(
            &conn,
            1,
            &repository_id,
            &workspace_id,
            "team",
            "user-01",
            &root_ref,
            &database_ref,
            2,
            CREATED,
        )
        .is_err(),
        "repository_kind must be 'user'"
    );
    assert!(
        insert_identity(
            &conn,
            1,
            &repository_id,
            &workspace_id,
            "user",
            "",
            &root_ref,
            &database_ref,
            2,
            CREATED,
        )
        .is_err(),
        "owner_id must not be empty"
    );
    assert!(
        insert_identity(
            &conn,
            1,
            &repository_id,
            &workspace_id,
            "user",
            "user-01",
            &wrong_root,
            &database_ref,
            2,
            CREATED,
        )
        .is_err(),
        "root_ref must derive from repository_id"
    );
    assert!(
        insert_identity(
            &conn,
            1,
            &repository_id,
            &workspace_id,
            "user",
            "user-01",
            &root_ref,
            &wrong_root,
            2,
            CREATED,
        )
        .is_err(),
        "database_ref must derive from root_ref"
    );
    assert!(
        insert_identity(
            &conn,
            1,
            &repository_id,
            &workspace_id,
            "user",
            "user-01",
            &root_ref,
            &database_ref,
            1,
            CREATED,
        )
        .is_err(),
        "layout_version must be 2"
    );
}

#[test]
fn a05_sqlite_timestamp_round_trip_accepts_only_normalized_values() {
    let conn = Connection::open_in_memory().expect("open");
    assert!(super::validate_utc_timestamp(&conn, CREATED, "created_at").is_ok());
    assert!(super::validate_utc_timestamp(&conn, "2026-12-18T12:00:00", "created_at").is_err());
    assert!(super::validate_utc_timestamp(&conn, "2026-02-30T12:00:00Z", "created_at").is_err());
}

#[test]
fn a06_identity_cannot_be_updated_deleted_or_replaced() {
    let conn = initialized();
    let before = identity_values(&conn);

    assert!(conn
        .execute("UPDATE repository_identity SET owner_id = 'attacker'", [])
        .is_err());
    assert!(conn.execute("DELETE FROM repository_identity", []).is_err());

    let root_ref = format!("repositories/{}", before.0);
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");
    assert!(conn
        .execute(
            "INSERT OR REPLACE INTO repository_identity(
                 singleton_id, repository_id, workspace_id, repository_kind,
                 owner_id, root_ref, database_ref, layout_version, created_at
             ) VALUES (1, ?1, ?2, 'user', 'attacker', ?3, ?4, 2, ?5)",
            params![before.0, before.1, root_ref, database_ref, CREATED],
        )
        .is_err());

    assert_eq!(identity_values(&conn), before);
    assert_eq!(identity_count(&conn), 1);
}

#[test]
fn a07_creation_audit_matches_the_initialized_identity() {
    let (mut conn, record) = fresh();
    initialize_operational_v2(&mut conn, &record).expect("initialize");

    let (event_type, result, target_kind, target_id, actor, details): (
        String,
        String,
        String,
        String,
        String,
        String,
    ) = conn
        .query_row(
            "SELECT event_type, result, target_kind, target_id, actor_user_id, details \
             FROM audit_events",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .expect("creation audit");

    assert_eq!(event_type, "repository.created");
    assert_eq!(result, "success");
    assert_eq!(target_kind, "repository");
    assert_eq!(target_id, record.repository_id());
    assert_eq!(actor, record.owner_id());
    let details: serde_json::Value = serde_json::from_str(&details).expect("details json");
    assert_eq!(details["repository_id"], record.repository_id());
    assert_eq!(details["workspace_id"], record.workspace_id());
    assert_eq!(details["layout_version"], 2);
    assert_eq!(audit_count(&conn), 1);
}

#[test]
fn a08_audit_is_append_only_and_validated() {
    let (mut conn, record) = fresh();
    initialize_operational_v2(&mut conn, &record).expect("initialize");

    let appended = AuditEvent::repository_created(&record, AUDITED).expect("audit");
    append_audit(&conn, &appended).expect("append");
    assert_eq!(audit_count(&conn), 2);

    assert!(append_audit(&conn, &appended).is_err(), "duplicate id");
    assert!(conn
        .execute(
            "INSERT OR REPLACE INTO audit_events SELECT * FROM audit_events LIMIT 1",
            [],
        )
        .is_err());
    assert!(conn
        .execute("UPDATE audit_events SET result = 'denied'", [])
        .is_err());
    assert!(conn.execute("DELETE FROM audit_events", []).is_err());
    assert_eq!(audit_count(&conn), 2);

    for details in ["not json", "[]", "\"text\""] {
        let id = new_uuid7();
        let row = RawAudit {
            details,
            ..RawAudit::valid(&id)
        };
        assert!(row.insert(&conn).is_err(), "details {details:?}");
    }
    let id = new_uuid7();
    let row = RawAudit {
        result: "maybe",
        ..RawAudit::valid(&id)
    };
    assert!(row.insert(&conn).is_err(), "result allowlist");
    assert_eq!(audit_count(&conn), 2);
}

#[test]
fn a09_mandatory_audit_failure_rolls_back_everything() {
    let (mut conn, record) = fresh();
    let result = initialize_with_hook(&mut conn, &record, &mut |step| {
        if step == InitStep::AuditInserted {
            Err(RepositoryError::InvalidAudit("forced".to_owned()))
        } else {
            Ok(())
        }
    });

    assert!(matches!(result, Err(RepositoryError::InvalidAudit(_))));
    assert_eq!(user_version(&conn), 0);
    assert_eq!(object_names(&conn, "table"), Vec::<String>::new());
    assert_eq!(object_names(&conn, "index"), Vec::<String>::new());
    assert_eq!(object_names(&conn, "trigger"), Vec::<String>::new());
}

fn file_backed_state(path: &std::path::Path) -> (String, String, i64) {
    let conn = Connection::open(path).expect("reopen");
    conn.query_row(
        "SELECT repository_id, owner_id, (SELECT COUNT(*) FROM audit_events) \
         FROM repository_identity",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .expect("identity state")
}

#[test]
fn a10_repeated_initialization_preserves_identity_and_data() {
    let root = crate::test_support::TestRoot::create("repository-v2");
    let path = root.path().join("repository.sqlite3");
    let record = valid_record();
    {
        let mut conn = Connection::open(&path).expect("open");
        initialize_operational_v2(&mut conn, &record).expect("first init");
    }
    let before = file_backed_state(&path);

    {
        let mut conn = Connection::open(&path).expect("reopen");
        let other = valid_record();
        let result = initialize_operational_v2(&mut conn, &other);
        assert!(matches!(
            result,
            Err(RepositoryError::UnsupportedSchemaVersion(2))
        ));
    }

    assert_eq!(file_backed_state(&path), before);
}

#[test]
fn a10_existing_database_without_a_version_is_never_adopted() {
    let mut conn = Connection::open_in_memory().expect("open");
    conn.execute_batch("CREATE TABLE legacy(id INTEGER PRIMARY KEY);")
        .expect("legacy table");
    let record = valid_record();

    let result = initialize_operational_v2(&mut conn, &record);

    assert!(matches!(result, Err(RepositoryError::ExistingDatabase)));
    assert_eq!(user_version(&conn), 0);
    assert_eq!(object_names(&conn, "table"), vec!["legacy"]);
}

#[test]
fn a10_version_one_database_is_never_upgraded() {
    let mut conn = Connection::open_in_memory().expect("open");
    conn.execute_batch(
        "CREATE TABLE memory_registry(memory_id TEXT PRIMARY KEY);
         PRAGMA user_version = 1;",
    )
    .expect("v1 database");
    let record = valid_record();

    let result = initialize_operational_v2(&mut conn, &record);

    assert!(matches!(
        result,
        Err(RepositoryError::UnsupportedSchemaVersion(1))
    ));
    assert_eq!(user_version(&conn), 1);
    assert_eq!(object_names(&conn, "table"), vec!["memory_registry"]);
}

#[test]
fn r1_01_mismatched_creation_audit_is_rejected_at_the_sql_boundary() {
    let conn = initialized();
    let (repository_id, workspace_id, owner_id, layout) = identity_values(&conn);
    let matching = creation_details(&repository_id, &workspace_id, layout);
    let wrong_repository = creation_details(&new_uuid7(), &workspace_id, layout);
    let wrong_workspace = creation_details(&repository_id, &new_uuid7(), layout);
    let wrong_layout = creation_details(&repository_id, &workspace_id, layout + 1);
    let case_id = new_uuid7();
    let wrong_target = new_uuid7();

    let cases = [
        (
            "repository_id",
            RawAudit {
                event_type: "repository.created",
                target_kind: "repository",
                target_id: &repository_id,
                actor_user_id: Some(&owner_id),
                details: &wrong_repository,
                ..RawAudit::valid(&case_id)
            },
        ),
        (
            "workspace_id",
            RawAudit {
                event_type: "repository.created",
                target_kind: "repository",
                target_id: &repository_id,
                actor_user_id: Some(&owner_id),
                details: &wrong_workspace,
                ..RawAudit::valid(&case_id)
            },
        ),
        (
            "layout_version",
            RawAudit {
                event_type: "repository.created",
                target_kind: "repository",
                target_id: &repository_id,
                actor_user_id: Some(&owner_id),
                details: &wrong_layout,
                ..RawAudit::valid(&case_id)
            },
        ),
        (
            "target",
            RawAudit {
                event_type: "repository.created",
                target_kind: "repository",
                target_id: &wrong_target,
                actor_user_id: Some(&owner_id),
                details: &matching,
                ..RawAudit::valid(&case_id)
            },
        ),
        (
            "actor",
            RawAudit {
                event_type: "repository.created",
                target_kind: "repository",
                target_id: &repository_id,
                actor_user_id: Some("attacker"),
                details: &matching,
                ..RawAudit::valid(&case_id)
            },
        ),
        (
            "result",
            RawAudit {
                event_type: "repository.created",
                target_kind: "repository",
                target_id: &repository_id,
                actor_user_id: Some(&owner_id),
                result: "denied",
                details: &matching,
                ..RawAudit::valid(&case_id)
            },
        ),
    ];
    for (label, row) in cases {
        assert!(row.insert(&conn).is_err(), "mismatched {label} must abort");
    }

    let matching_id = new_uuid7();
    let matching_row = RawAudit {
        event_type: "repository.created",
        target_kind: "repository",
        target_id: &repository_id,
        actor_user_id: Some(&owner_id),
        details: &matching,
        ..RawAudit::valid(&matching_id)
    };
    matching_row
        .insert(&conn)
        .expect("a fully matching creation audit is accepted");
}

#[test]
fn r1_02_sqlite_prefixed_lookalike_table_is_rejected_without_mutation() {
    let mut conn = Connection::open_in_memory().expect("open");
    conn.execute_batch("CREATE TABLE sqliteXexisting(id INTEGER PRIMARY KEY);")
        .expect("lookalike table");
    let record = valid_record();

    let result = initialize_operational_v2(&mut conn, &record);

    assert!(matches!(result, Err(RepositoryError::ExistingDatabase)));
    assert_eq!(user_version(&conn), 0);
    assert_eq!(object_names(&conn, "table"), vec!["sqliteXexisting"]);
}

#[test]
fn r1_02_existing_view_is_rejected_without_mutation() {
    let mut conn = Connection::open_in_memory().expect("open");
    conn.execute_batch("CREATE VIEW legacy_view AS SELECT 1 AS id;")
        .expect("legacy view");
    let record = valid_record();

    let result = initialize_operational_v2(&mut conn, &record);

    assert!(matches!(result, Err(RepositoryError::ExistingDatabase)));
    assert_eq!(user_version(&conn), 0);
    assert_eq!(object_names(&conn, "view"), vec!["legacy_view"]);
}

#[test]
fn r1_04_future_versioned_database_is_preserved() {
    let mut conn = Connection::open_in_memory().expect("open");
    conn.execute_batch(
        "CREATE TABLE future_data(id INTEGER PRIMARY KEY);
         PRAGMA user_version = 99;",
    )
    .expect("future database");
    let record = valid_record();

    let result = initialize_operational_v2(&mut conn, &record);

    assert!(matches!(
        result,
        Err(RepositoryError::UnsupportedSchemaVersion(99))
    ));
    assert_eq!(user_version(&conn), 99);
    assert_eq!(object_names(&conn, "table"), vec!["future_data"]);
}

#[test]
fn r1_05_competing_initialization_is_serialized_and_rejected() {
    let root = crate::test_support::TestRoot::create("repository-v2-competing");
    let path = root.path().join("repository.sqlite3");

    let first = Connection::open(&path).expect("open first");
    first
        .execute_batch(
            "PRAGMA busy_timeout=5000;
             BEGIN IMMEDIATE;
             CREATE TABLE competing_marker(id INTEGER PRIMARY KEY);
             PRAGMA user_version = 2;",
        )
        .expect("first writer begins");

    let second_path = path.clone();
    let second_record = valid_record();
    let second = std::thread::spawn(move || {
        let mut conn = Connection::open(&second_path).expect("open second");
        initialize_operational_v2(&mut conn, &second_record)
    });

    std::thread::sleep(Duration::from_millis(200));
    first.execute_batch("COMMIT;").expect("first commits");
    let result = second.join().expect("second thread");

    assert!(matches!(
        result,
        Err(RepositoryError::UnsupportedSchemaVersion(2))
    ));
    let check = Connection::open(&path).expect("reopen");
    assert_eq!(user_version(&check), 2);
    assert_eq!(object_names(&check, "table"), vec!["competing_marker"]);
}

#[test]
fn r1_06_direct_sql_rejects_nul_in_identifiers_and_uuids() {
    let conn = schema_only();
    let repository_id = new_uuid7();
    let workspace_id = new_uuid7();
    let root_ref = format!("repositories/{repository_id}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");

    let embedded = format!("{}\u{0}{}", &repository_id[..5], &repository_id[6..]);
    let embedded_root = format!("repositories/{embedded}");
    let embedded_database = format!("{embedded_root}/.state/repository.sqlite3");
    assert!(
        insert_identity(
            &conn,
            1,
            &embedded,
            &workspace_id,
            "user",
            "user-01",
            &embedded_root,
            &embedded_database,
            2,
            CREATED
        )
        .is_err(),
        "embedded NUL in repository_id"
    );
    let trailing = format!("{repository_id}\u{0}");
    let trailing_root = format!("repositories/{trailing}");
    let trailing_database = format!("{trailing_root}/.state/repository.sqlite3");
    assert!(
        insert_identity(
            &conn,
            1,
            &trailing,
            &workspace_id,
            "user",
            "user-01",
            &trailing_root,
            &trailing_database,
            2,
            CREATED
        )
        .is_err(),
        "trailing NUL in repository_id"
    );
    assert!(
        insert_identity(
            &conn,
            1,
            &repository_id,
            &workspace_id,
            "user",
            "user\u{0}01",
            &root_ref,
            &database_ref,
            2,
            CREATED
        )
        .is_err(),
        "NUL in owner_id"
    );
    let stamp_nul = format!("{}\u{0}{}", &CREATED[..18], &CREATED[19..]);
    assert!(
        insert_identity(
            &conn,
            1,
            &repository_id,
            &workspace_id,
            "user",
            "user-01",
            &root_ref,
            &database_ref,
            2,
            &stamp_nul
        )
        .is_err(),
        "NUL in created_at"
    );

    let id = new_uuid7();
    let value_nul = "value\u{0}".to_owned();
    let audit_nul = format!("{id}\u{0}");
    assert!(
        RawAudit::valid(&audit_nul).insert(&conn).is_err(),
        "audit_id"
    );
    for (label, row) in [
        (
            "request_id",
            RawAudit {
                request_id: &value_nul,
                ..RawAudit::valid(&id)
            },
        ),
        (
            "target_id",
            RawAudit {
                target_id: &value_nul,
                ..RawAudit::valid(&id)
            },
        ),
        (
            "event_type",
            RawAudit {
                event_type: &value_nul,
                ..RawAudit::valid(&id)
            },
        ),
        (
            "target_kind",
            RawAudit {
                target_kind: &value_nul,
                ..RawAudit::valid(&id)
            },
        ),
        (
            "operation_id",
            RawAudit {
                operation_id: Some(&value_nul),
                ..RawAudit::valid(&id)
            },
        ),
        (
            "actor_user_id",
            RawAudit {
                actor_user_id: Some(&value_nul),
                ..RawAudit::valid(&id)
            },
        ),
        (
            "actor_principal_id",
            RawAudit {
                actor_principal_id: Some(&value_nul),
                ..RawAudit::valid(&id)
            },
        ),
        (
            "integration_id",
            RawAudit {
                integration_id: Some(&value_nul),
                ..RawAudit::valid(&id)
            },
        ),
    ] {
        assert!(row.insert(&conn).is_err(), "NUL in {label}");
    }
}

#[test]
fn r1_07_direct_sql_rejects_empty_required_and_invalid_optional_identifiers() {
    let conn = schema_only();
    let id = new_uuid7();

    for (label, row) in [
        (
            "request_id",
            RawAudit {
                request_id: "",
                ..RawAudit::valid(&id)
            },
        ),
        (
            "target_id",
            RawAudit {
                target_id: "",
                ..RawAudit::valid(&id)
            },
        ),
        (
            "event_type",
            RawAudit {
                event_type: "   ",
                ..RawAudit::valid(&id)
            },
        ),
        (
            "target_kind",
            RawAudit {
                target_kind: "",
                ..RawAudit::valid(&id)
            },
        ),
        (
            "operation_id",
            RawAudit {
                operation_id: Some(""),
                ..RawAudit::valid(&id)
            },
        ),
        (
            "actor_user_id",
            RawAudit {
                actor_user_id: Some(""),
                ..RawAudit::valid(&id)
            },
        ),
        (
            "actor_principal_id",
            RawAudit {
                actor_principal_id: Some(""),
                ..RawAudit::valid(&id)
            },
        ),
        (
            "integration_id",
            RawAudit {
                integration_id: Some(""),
                ..RawAudit::valid(&id)
            },
        ),
    ] {
        assert!(row.insert(&conn).is_err(), "invalid {label}");
    }
}

#[test]
fn r1_08_direct_sql_rejects_invalid_timestamps_in_both_tables() {
    let conn = schema_only();
    let (repository_id, workspace_id) = (new_uuid7(), new_uuid7());
    let root_ref = format!("repositories/{repository_id}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");

    for stamp in [
        "2026-02-30T12:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-12-18T24:00:00Z",
        "2026-12-18T12:00:00",
        "2026-12-18 12:00:00Z",
        "2026-12-18T12:00:00+00:00",
        "2026-12-18T12:00:60Z",
    ] {
        assert!(
            insert_identity(
                &conn,
                1,
                &repository_id,
                &workspace_id,
                "user",
                "user-01",
                &root_ref,
                &database_ref,
                2,
                stamp
            )
            .is_err(),
            "identity must reject {stamp}"
        );
        let id = new_uuid7();
        let row = RawAudit {
            occurred_at: stamp,
            ..RawAudit::valid(&id)
        };
        assert!(row.insert(&conn).is_err(), "audit must reject {stamp}");
    }
}

#[test]
fn r1_09_direct_sql_accepts_leap_day_and_valid_nullable_fields() {
    let conn = schema_only();
    let (repository_id, workspace_id) = (new_uuid7(), new_uuid7());
    let root_ref = format!("repositories/{repository_id}");
    let database_ref = format!("{root_ref}/.state/repository.sqlite3");
    insert_identity(
        &conn,
        1,
        &repository_id,
        &workspace_id,
        "user",
        "user-01",
        &root_ref,
        &database_ref,
        2,
        "2028-02-29T00:00:00Z",
    )
    .expect("leap-day identity timestamp");

    let id = new_uuid7();
    let row = RawAudit {
        occurred_at: "2024-02-29T23:59:59Z",
        ..RawAudit::valid(&id)
    };
    row.insert(&conn).expect("leap-day audit timestamp");

    let id = new_uuid7();
    let row = RawAudit {
        operation_id: Some("operation-1"),
        actor_user_id: Some("user-01"),
        actor_principal_id: Some("principal-1"),
        integration_id: Some("integration-1"),
        ..RawAudit::valid(&id)
    };
    row.insert(&conn)
        .expect("all nullable identifiers populated");
}

#[test]
fn r2_01_creation_audit_requires_the_repository_target_kind() {
    let conn = initialized();
    let (repository_id, workspace_id, owner_id, layout) = identity_values(&conn);
    let matching = creation_details(&repository_id, &workspace_id, layout);

    for target_kind in ["memory", "user", "target"] {
        let id = new_uuid7();
        let row = RawAudit {
            event_type: "repository.created",
            target_kind,
            target_id: &repository_id,
            actor_user_id: Some(&owner_id),
            details: &matching,
            ..RawAudit::valid(&id)
        };
        assert!(
            row.insert(&conn).is_err(),
            "target_kind {target_kind:?} must abort"
        );
    }

    let id = new_uuid7();
    let row = RawAudit {
        event_type: "repository.created",
        target_kind: "repository",
        target_id: &repository_id,
        actor_user_id: Some(&owner_id),
        details: &matching,
        ..RawAudit::valid(&id)
    };
    row.insert(&conn)
        .expect("correct repository.created event succeeds");

    // Unrelated audit event semantics are unchanged: a non-creation event can
    // still use another target kind.
    let id = new_uuid7();
    let row = RawAudit {
        target_kind: "memory",
        ..RawAudit::valid(&id)
    };
    row.insert(&conn)
        .expect("non-creation events keep their target kinds");
}

#[test]
fn r2_02_nonblank_kinds_reject_all_ascii_whitespace() {
    let conn = schema_only();
    let whitespace = [
        " ",
        "\t",
        "\n",
        "\r",
        "\u{0b}",
        "\u{0c}",
        "\t \n\r\u{0b}\u{0c}",
        "\t \t",
    ];
    for value in whitespace {
        let id = new_uuid7();
        let row = RawAudit {
            event_type: value,
            ..RawAudit::valid(&id)
        };
        assert!(row.insert(&conn).is_err(), "event_type {value:?}");

        let id = new_uuid7();
        let row = RawAudit {
            target_kind: value,
            ..RawAudit::valid(&id)
        };
        assert!(row.insert(&conn).is_err(), "target_kind {value:?}");
    }

    let id = new_uuid7();
    let row = RawAudit {
        event_type: "test.event",
        target_kind: "memory",
        ..RawAudit::valid(&id)
    };
    row.insert(&conn).expect("valid nonblank kinds");

    let mixed = " \t\u{0}\n ".to_owned();
    let id = new_uuid7();
    let row = RawAudit {
        event_type: &mixed,
        ..RawAudit::valid(&id)
    };
    assert!(row.insert(&conn).is_err(), "mixed whitespace and NUL");
}

// -- MA-IMP-05A-1C: trusted binding, identity reader and compatibility -------

const PASS: &str = "correct horse battery staple";
pub(super) const AUDIENCE: &str = "memory-atlas";
const ACTIVATED: &str = "2026-12-19T12:00:00Z";

/// Serializes the tests that read or write the deployment environment.
pub(super) static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Restores one environment variable when dropped.
pub(super) struct EnvGuard {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvGuard {
    pub(super) fn set(key: &'static str, value: &str) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

/// Minimal executor for the one completion future used here.
///
/// `tokio::sync::oneshot` needs no runtime, so the future is driven by thread
/// parking in tests that do not need a Tokio runtime.
pub(super) fn block_on<F: std::future::Future>(future: F) -> F::Output {
    struct ThreadWake(std::thread::Thread);
    impl Wake for ThreadWake {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.unpark();
        }
        fn wake_by_ref(self: &std::sync::Arc<Self>) {
            self.0.unpark();
        }
    }
    let mut future = Box::pin(future);
    let waker = Waker::from(std::sync::Arc::new(ThreadWake(std::thread::current())));
    let mut context = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::park(),
        }
    }
}

/// One isolated deployment with a bootstrapped account, a session and one
/// active personal repository registry row.
pub(super) struct BindingFixture {
    /// Declared before the root so it is dropped while the directory exists.
    authority: Option<PasswordAuthority>,
    deployment: DeploymentRoot,
    root: crate::test_support::TestRoot,
    user_id: String,
    principal_id: String,
    session_secret: String,
}

impl BindingFixture {
    pub(super) fn create(tag: &str) -> Self {
        let _lock = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let root = crate::test_support::TestRoot::create(tag);
        let _root = EnvGuard::set(
            DEPLOYMENT_ROOT_ENV,
            root.path().to_str().expect("utf-8 fixture path"),
        );
        let _audience = EnvGuard::set(DEPLOYMENT_AUDIENCE_ENV, AUDIENCE);
        let deployment = DeploymentRoot::from_environment().expect("deployment root");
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
            .login("ada@example.test", PASS, None, AUDIENCE)
            .expect("login");
        let user_id = bootstrap.user_id().to_owned();
        let principal_id = issued
            .context()
            .principal()
            .principal_id()
            .as_str()
            .to_owned();
        let session_secret = issued.secret().expose_secret().to_owned();
        let mut fixture = Self {
            authority: Some(authority),
            deployment,
            root,
            user_id,
            principal_id,
            session_secret,
        };
        fixture.seed_personal_repository();
        fixture
    }

    pub(super) fn authority(&self) -> &PasswordAuthority {
        self.authority.as_ref().expect("authority is open")
    }

    pub(super) fn deployment_root(&self) -> &Path {
        self.deployment.path()
    }

    /// The trusted deployment authority itself, as the lock API requires it.
    pub(super) fn deployment(&self) -> &DeploymentRoot {
        &self.deployment
    }

    /// Inserts the registry row while the authority is closed, then reopens it.
    ///
    /// This mirrors a provisioning writer: the accounts database keeps a
    /// single writer at any time.
    fn seed_personal_repository(&mut self) {
        drop(self.authority.take());
        let path = accounts_database_path(self.root.path());
        let connection = Connection::open(&path).expect("raw accounts connection");
        let repository_id = new_uuid7();
        let root_ref = format!("repositories/{repository_id}");
        let database_ref = format!("{root_ref}/.state/repository.sqlite3");
        connection
            .execute(
                "INSERT INTO repositories(
                     repository_id, kind, owner_id, root_ref, database_ref,
                     provisioning_state, created_at, activated_at
                 ) VALUES (?1, 'user', ?2, ?3, ?4, 'active', ?5, ?6)",
                params![
                    repository_id,
                    self.user_id,
                    root_ref,
                    database_ref,
                    CREATED,
                    ACTIVATED
                ],
            )
            .expect("insert repositories row");
        drop(connection);
        self.authority = Some(PasswordAuthority::open(&self.deployment).expect("reopen authority"));
    }

    pub(super) fn binding(&self) -> VerifiedRepositoryBinding {
        let resolution = block_on(
            self.authority()
                .resolve_personal_repository_async(&self.session_secret, AUDIENCE),
        )
        .expect("resolution");
        match resolution {
            PersonalRepositoryResolution::Active(binding) => binding,
            other => panic!("expected an active binding, got {other:?}"),
        }
    }

    pub(super) fn record(&self, binding: &VerifiedRepositoryBinding) -> RepositoryIdentityRecord {
        RepositoryIdentityRecord::new(
            binding.repository_id(),
            &new_uuid7(),
            binding.owner_user_id(),
            CREATED,
        )
        .expect("identity record")
    }

    /// Edits persisted accounts rows with the authority closed, then reopens it.
    pub(super) fn with_connection<T>(&mut self, edit: impl FnOnce(&Connection) -> T) -> T {
        drop(self.authority.take());
        let connection =
            Connection::open(accounts_database_path(self.root.path())).expect("raw accounts");
        let outcome = edit(&connection);
        drop(connection);
        self.authority = Some(PasswordAuthority::open(&self.deployment).expect("reopen authority"));
        outcome
    }

    pub(super) fn session_secret(&self) -> &str {
        &self.session_secret
    }

    pub(super) fn user_id(&self) -> &str {
        &self.user_id
    }

    /// Moves the authority out for a service that owns it.
    pub(super) fn take_authority(&mut self) -> PasswordAuthority {
        self.authority.take().expect("authority is open")
    }
}

/// The one SQLite database directly under a deployment root.
pub(super) fn accounts_database_path(root: &Path) -> PathBuf {
    let mut databases = std::fs::read_dir(root)
        .expect("read deployment root")
        .map(|entry| entry.expect("deployment entry").path())
        .filter(|path| {
            path.extension().and_then(|extension| extension.to_str()) == Some("sqlite3")
        });
    let database = databases.next().expect("accounts database exists");
    assert!(databases.next().is_none(), "exactly one accounts database");
    database
}

fn initialized_with(record: &RepositoryIdentityRecord) -> Connection {
    let mut conn = Connection::open_in_memory().expect("open in memory");
    initialize_operational_v2(&mut conn, record).expect("initialize v2");
    conn
}

/// Fixture corruption only: relaxes the schema so one persisted value can be
/// replaced, simulating a damaged database the production writer could never
/// create.
fn corrupt_identity(conn: &Connection, assignment: &str) {
    conn.execute_batch(
        "DROP TRIGGER IF EXISTS repository_identity_no_update;
         PRAGMA ignore_check_constraints = ON;",
    )
    .expect("relax identity fixture");
    conn.execute(&format!("UPDATE repository_identity SET {assignment}"), [])
        .expect("corrupt identity fixture");
}

fn file_digest(path: &Path) -> Vec<u8> {
    let bytes = std::fs::read(path).expect("read database file");
    Sha256::digest(bytes).to_vec()
}

#[test]
fn a21_matching_binding_and_identity_succeed() {
    let fixture = BindingFixture::create("a21");
    let binding = fixture.binding();
    let record = fixture.record(&binding);
    let conn = initialized_with(&record);

    assert_eq!(binding.owner_principal_id(), fixture.principal_id);
    let read = read_repository_identity(&conn).expect("reader accepts the identity");
    assert_eq!(read.repository_id(), binding.repository_id());
    assert_eq!(read.workspace_id(), record.workspace_id());
    assert_eq!(read.owner_id(), binding.owner_user_id());
    assert_eq!(read.repository_kind(), "user");
    assert_eq!(read.layout_version(), 2);

    let verified = verify_repository_identity(&binding, &read, fixture.deployment_root())
        .expect("binding and identity agree");
    assert_eq!(verified.repository_id(), binding.repository_id());
    assert_eq!(verified.owner_user_id(), binding.owner_user_id());
    assert_eq!(verified.owner_principal_id(), binding.owner_principal_id());
    assert_eq!(verified.workspace_id(), record.workspace_id());
    assert_eq!(verified.repository_kind(), "user");
    assert_eq!(verified.root_ref(), binding.root_ref());
    assert_eq!(verified.database_ref(), binding.database_ref());
    assert!(verified.is_bound_to_deployment(fixture.deployment_root()));

    // Repeated inspection is deterministic and non-mutating.
    assert_eq!(read_repository_identity(&conn).expect("second read"), read);
    assert_eq!(
        classify_schema(&conn).expect("classify"),
        SchemaCompatibility::FoundationV2
    );
    assert_eq!(
        classify_schema(&conn).expect("classify again"),
        SchemaCompatibility::FoundationV2
    );
}

#[test]
fn a22_missing_and_duplicate_identity_are_rejected() {
    let schema_only_conn = schema_only();
    assert!(matches!(
        read_repository_identity(&schema_only_conn),
        Err(RepositoryError::MissingIdentity)
    ));

    let conn = initialized();
    conn.execute_batch(
        "DROP TRIGGER repository_identity_no_reinsert;
         PRAGMA ignore_check_constraints = ON;",
    )
    .expect("relax identity fixture");
    insert_valid_identity(&conn, 2).expect("second row in a corrupted fixture");
    assert!(matches!(
        read_repository_identity(&conn),
        Err(RepositoryError::MalformedIdentity(_))
    ));
}

#[test]
fn a23_repository_id_mismatch_is_rejected() {
    let fixture = BindingFixture::create("a23");
    let binding = fixture.binding();
    let record =
        RepositoryIdentityRecord::new(&new_uuid7(), &new_uuid7(), binding.owner_user_id(), CREATED)
            .expect("record");

    let error = verify_repository_identity(&binding, &record, fixture.deployment_root())
        .expect_err("repository id mismatch");
    assert!(matches!(
        error,
        RepositoryError::BindingMismatch("repository_id")
    ));
}

#[test]
fn a24_owner_mismatch_is_rejected() {
    let fixture = BindingFixture::create("a24");
    let binding = fixture.binding();
    let record = RepositoryIdentityRecord::new(
        binding.repository_id(),
        &new_uuid7(),
        "other-owner",
        CREATED,
    )
    .expect("record");

    let error = verify_repository_identity(&binding, &record, fixture.deployment_root())
        .expect_err("owner mismatch");
    assert!(matches!(
        error,
        RepositoryError::BindingMismatch("owner_user_id")
    ));
}

#[test]
fn a25_kind_mismatch_is_rejected_by_the_reader() {
    let record = valid_record();
    let conn = initialized_with(&record);
    corrupt_identity(&conn, "repository_kind = 'team'");

    assert!(matches!(
        read_repository_identity(&conn),
        Err(RepositoryError::MalformedIdentity(_))
    ));
}

#[test]
fn a26_database_ref_mismatch_is_rejected() {
    let record = valid_record();
    let conn = initialized_with(&record);
    corrupt_identity(
        &conn,
        "database_ref = 'repositories/other/.state/repository.sqlite3'",
    );

    assert!(matches!(
        read_repository_identity(&conn),
        Err(RepositoryError::MalformedIdentity(_))
    ));
}

#[test]
fn a27_root_ref_mismatch_is_rejected() {
    let record = valid_record();
    let conn = initialized_with(&record);
    corrupt_identity(&conn, "root_ref = 'repositories/other'");

    assert!(matches!(
        read_repository_identity(&conn),
        Err(RepositoryError::MalformedIdentity(_))
    ));
}

#[test]
fn a28_incompatible_layout_version_is_rejected() {
    let record = valid_record();
    let conn = initialized_with(&record);
    corrupt_identity(&conn, "layout_version = 1");

    assert!(matches!(
        read_repository_identity(&conn),
        Err(RepositoryError::IncompatibleLayout(1))
    ));
}

#[test]
fn a29_invalid_workspace_identifiers_are_rejected() {
    let record = valid_record();
    let repository_id = record.repository_id().to_owned();
    let workspace_id = record.workspace_id().to_owned();
    let version_four = format!("{}4{}", &workspace_id[..14], &workspace_id[15..]);
    let candidates = [
        workspace_id.to_uppercase(),
        version_four,
        "not-a-uuid".to_owned(),
        repository_id,
    ];

    for candidate in candidates {
        let conn = initialized_with(&record);
        corrupt_identity(&conn, &format!("workspace_id = '{candidate}'"));
        assert!(
            read_repository_identity(&conn).is_err(),
            "workspace_id {candidate:?} must be rejected"
        );
    }
}

#[test]
fn a30_legacy_v1_is_classified_without_mutation() {
    let root = crate::test_support::TestRoot::create("compat-legacy");
    let path = root.path().join("operational.sqlite3");
    let user_id = new_uuid7();
    {
        let mut store = OperationalStore::open(&path).expect("open legacy store");
        store.migrate().expect("migrate legacy");
        store
            .insert_user(&NewUser {
                user_id: user_id.clone(),
                principal_id: new_uuid7(),
                display_name: Some("Ada".to_owned()),
                status: "active".to_owned(),
                created_at: CREATED.to_owned(),
            })
            .expect("insert legacy user");
    }
    // A read-only classifier must not have to create WAL side files, so the
    // journal is normalized before the baseline hash.
    {
        let conn = Connection::open(&path).expect("normalize journal");
        conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA journal_mode=DELETE;")
            .expect("normalize journal");
    }
    let before = file_digest(&path);
    {
        let conn = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("read-only connection");
        assert_eq!(
            classify_schema(&conn).expect("classify legacy"),
            SchemaCompatibility::LegacyV1
        );
        let display: Option<String> = conn
            .query_row(
                "SELECT display_name FROM users WHERE user_id = ?1",
                [&user_id],
                |row| row.get(0),
            )
            .expect("legacy data row");
        assert_eq!(display.as_deref(), Some("Ada"));
    }
    assert_eq!(file_digest(&path), before, "classification must not mutate");
}

#[test]
fn a31_future_schema_version_is_unsupported_without_mutation() {
    let conn = Connection::open_in_memory().expect("open");
    conn.execute_batch(
        "CREATE TABLE future_data(id INTEGER PRIMARY KEY);
         PRAGMA user_version = 99;",
    )
    .expect("future database");

    assert_eq!(
        classify_schema(&conn).expect("classify future"),
        SchemaCompatibility::Unsupported(99)
    );
    assert_eq!(user_version(&conn), 99);
    assert_eq!(object_names(&conn, "table"), vec!["future_data"]);
}

#[test]
fn a32_incomplete_v2_schemas_are_invalid() {
    let conn = initialized();
    conn.execute_batch("DROP TRIGGER repository_identity_no_update;")
        .expect("drop trigger");
    assert_eq!(
        classify_schema(&conn).expect("classify"),
        SchemaCompatibility::Invalid
    );

    let conn = initialized();
    conn.execute_batch("DROP TABLE audit_events;")
        .expect("drop audit table");
    assert_eq!(
        classify_schema(&conn).expect("classify"),
        SchemaCompatibility::Invalid
    );

    let conn = schema_only();
    conn.execute_batch("PRAGMA user_version = 2;")
        .expect("claim version two");
    assert_eq!(
        classify_schema(&conn).expect("classify"),
        SchemaCompatibility::Invalid
    );
}

#[test]
fn a33_version_zero_databases_are_unrecognized_without_mutation() {
    let empty = Connection::open_in_memory().expect("open");
    assert_eq!(
        classify_schema(&empty).expect("classify empty"),
        SchemaCompatibility::Unrecognized
    );
    assert_eq!(user_version(&empty), 0);
    assert_eq!(object_names(&empty, "table"), Vec::<String>::new());

    let conn = Connection::open_in_memory().expect("open");
    conn.execute_batch("CREATE TABLE legacy(id INTEGER PRIMARY KEY);")
        .expect("legacy table");
    assert_eq!(
        classify_schema(&conn).expect("classify tabled"),
        SchemaCompatibility::Unrecognized
    );
    assert_eq!(user_version(&conn), 0);
    assert_eq!(object_names(&conn, "table"), vec!["legacy"]);
}

#[test]
fn a36_compatibility_inspection_does_not_mutate_v2() {
    let root = crate::test_support::TestRoot::create("compat-v2");
    let path = root.path().join("repository.sqlite3");
    let record = valid_record();
    {
        let mut conn = Connection::open(&path).expect("open");
        initialize_operational_v2(&mut conn, &record).expect("initialize v2");
    }
    let before_hash = file_digest(&path);
    let (before_identity, before_audit) = {
        let conn = Connection::open(&path).expect("open");
        (identity_values(&conn), audit_count(&conn))
    };
    {
        let conn = Connection::open(&path).expect("open inspect");
        assert_eq!(
            classify_schema(&conn).expect("classify"),
            SchemaCompatibility::FoundationV2
        );
        assert_eq!(
            classify_schema(&conn).expect("classify again"),
            SchemaCompatibility::FoundationV2
        );
        let read = read_repository_identity(&conn).expect("reader");
        assert_eq!(read.repository_id(), record.repository_id());
    }
    assert_eq!(file_digest(&path), before_hash);
    let conn = Connection::open(&path).expect("reopen");
    assert_eq!(identity_values(&conn), before_identity);
    assert_eq!(audit_count(&conn), before_audit);
}

#[test]
fn c01_binding_is_rejected_for_another_deployment() {
    let fixture = BindingFixture::create("binding-deployment");
    let binding = fixture.binding();
    let record = fixture.record(&binding);
    let unrelated = crate::test_support::TestRoot::create("binding-deployment-unrelated");

    let error = verify_repository_identity(&binding, &record, unrelated.path())
        .expect_err("another deployment must not verify");
    assert!(matches!(
        error,
        RepositoryError::BindingMismatch("deployment")
    ));
}

#[test]
fn c01_reader_rejects_malformed_timestamps_and_nuls() {
    let record = valid_record();
    for stamp in [
        "2026-12-18T12:00:60Z",
        "2026-12-18T24:00:00Z",
        "2026-12-18T12:60:00Z",
        "2026-12-18T12:00:00",
        "2026-02-30T12:00:00Z",
        "2026-12-18 12:00:00Z",
    ] {
        let conn = initialized_with(&record);
        corrupt_identity(&conn, &format!("created_at = '{stamp}'"));
        assert!(
            matches!(
                read_repository_identity(&conn),
                Err(RepositoryError::InvalidTimestamp(_))
            ),
            "created_at {stamp:?} must be rejected"
        );
    }

    let conn = initialized_with(&record);
    corrupt_identity(&conn, "owner_id = 'user' || char(0) || '01'");
    assert!(matches!(
        read_repository_identity(&conn),
        Err(RepositoryError::InvalidIdentity(_))
    ));

    let conn = initialized_with(&record);
    corrupt_identity(
        &conn,
        "created_at = substr(created_at, 1, 18) || char(0) || substr(created_at, 20)",
    );
    assert!(matches!(
        read_repository_identity(&conn),
        Err(RepositoryError::InvalidTimestamp(_))
    ));
}

// -- MA-IMP-05A-1C-R1: trusted-DDL reference regressions ----------------------

/// The trusted v2 schema text with exactly one alteration applied.
///
/// The anchor must exist exactly as written, so a fixture can never silently
/// stop testing what it claims to test.
fn altered_v2_schema(from: &str, to: &str) -> String {
    let schema = schema_sql();
    assert!(schema.contains(from), "fixture anchor must exist: {from}");
    schema.replacen(from, to, 1)
}

/// The trusted legacy DDL with exactly one alteration applied.
fn altered_legacy_schema(from: &str, to: &str) -> String {
    assert!(
        SCHEMA_V1.contains(from),
        "fixture anchor must exist: {from}"
    );
    SCHEMA_V1.replacen(from, to, 1)
}

/// A v2 candidate built from arbitrary schema text, completed with a valid
/// identity row and a claimed version.
///
/// Malformed fixtures are created here, before any read-only inspection.
fn v2_candidate(schema: &str) -> Connection {
    let conn = Connection::open_in_memory().expect("open in memory");
    conn.execute_batch(schema).expect("candidate schema");
    insert_valid_identity(&conn, 1).expect("candidate identity");
    conn.execute_batch("PRAGMA user_version = 2;")
        .expect("claim version two");
    conn
}

fn v2_candidate_with(from: &str, to: &str) -> Connection {
    v2_candidate(&altered_v2_schema(from, to))
}

/// A v2 candidate whose named trigger is replaced by an arbitrary definition.
fn v2_candidate_with_trigger(name: &str, definition: &str) -> Connection {
    let conn = schema_only();
    conn.execute_batch(&format!("DROP TRIGGER {name};"))
        .expect("drop trigger");
    conn.execute_batch(definition).expect("replacement trigger");
    insert_valid_identity(&conn, 1).expect("candidate identity");
    conn.execute_batch("PRAGMA user_version = 2;")
        .expect("claim version two");
    conn
}

/// A v2 candidate whose named index is replaced by an arbitrary definition.
fn v2_candidate_with_index(name: &str, definition: &str) -> Connection {
    let conn = schema_only();
    conn.execute_batch(&format!("DROP INDEX {name};"))
        .expect("drop index");
    conn.execute_batch(definition).expect("replacement index");
    insert_valid_identity(&conn, 1).expect("candidate identity");
    conn.execute_batch("PRAGMA user_version = 2;")
        .expect("claim version two");
    conn
}

/// A legacy candidate built from arbitrary legacy schema text.
fn legacy_candidate(schema: &str) -> Connection {
    let conn = Connection::open_in_memory().expect("open in memory");
    conn.execute_batch(schema).expect("legacy candidate schema");
    conn.execute_batch("PRAGMA user_version = 1;")
        .expect("claim version one");
    conn
}

fn assert_invalid(conn: &Connection) {
    assert_eq!(
        classify_schema(conn).expect("classify"),
        SchemaCompatibility::Invalid
    );
}

fn sqlite_master_rows(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
    let mut statement = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name")
        .expect("prepare master");
    let rows = statement
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .expect("query master");
    rows.map(|row| row.expect("master row")).collect()
}

#[test]
fn c1c_r1_01_valid_legacy_and_foundation_remain_classified() {
    let legacy = legacy_candidate(SCHEMA_V1);
    assert_eq!(
        classify_schema(&legacy).expect("classify legacy"),
        SchemaCompatibility::LegacyV1
    );
    let foundation = initialized();
    assert_eq!(
        classify_schema(&foundation).expect("classify foundation"),
        SchemaCompatibility::FoundationV2
    );
}

#[test]
fn c1c_r1_02_same_name_ineffective_audit_delete_trigger_is_rejected() {
    let conn = v2_candidate_with_trigger(
        "repository_audit_no_delete",
        "CREATE TRIGGER repository_audit_no_delete BEFORE DELETE ON audit_events
         BEGIN
             SELECT 1;
         END;",
    );
    assert_invalid(&conn);
}

#[test]
fn c1c_r1_03_altered_identity_immutability_trigger_is_rejected() {
    for (name, definition) in [
        (
            "repository_identity_no_update",
            "CREATE TRIGGER repository_identity_no_update BEFORE UPDATE ON repository_identity
             BEGIN SELECT 1; END;",
        ),
        (
            "repository_identity_no_delete",
            "CREATE TRIGGER repository_identity_no_delete BEFORE DELETE ON repository_identity
             BEGIN SELECT 1; END;",
        ),
        (
            "repository_identity_no_reinsert",
            "CREATE TRIGGER repository_identity_no_reinsert BEFORE INSERT ON repository_identity
             BEGIN SELECT 1; END;",
        ),
    ] {
        assert_invalid(&v2_candidate_with_trigger(name, definition));
    }
}

#[test]
fn c1c_r1_04_missing_or_weakened_audit_result_check_is_rejected() {
    let removed = v2_candidate_with(
        "result TEXT NOT NULL CHECK(result IN ('success', 'denied', 'failed')),",
        "result TEXT NOT NULL,",
    );
    assert_invalid(&removed);

    let weakened = v2_candidate_with(
        "result TEXT NOT NULL CHECK(result IN ('success', 'denied', 'failed')),",
        "result TEXT NOT NULL CHECK(result IS NOT NULL),",
    );
    assert_invalid(&weakened);
}

#[test]
fn c1c_r1_05_altered_creation_audit_binding_trigger_is_rejected() {
    assert_invalid(&v2_candidate_with_trigger(
        "repository_creation_audit_is_bound",
        "CREATE TRIGGER repository_creation_audit_is_bound BEFORE INSERT ON audit_events
         BEGIN SELECT 1; END;",
    ));
    // Removing one binding clause is enough to be rejected.
    assert_invalid(&v2_candidate_with(
        "AND json_extract(NEW.details, '$.layout_version') = layout_version",
        "",
    ));
}

#[test]
fn c1c_r1_06_incorrect_partial_index_predicate_is_rejected() {
    assert_invalid(&v2_candidate_with_index(
        "ix_repository_audit_operation",
        "CREATE INDEX ix_repository_audit_operation ON audit_events(operation_id)
             WHERE operation_id IS NULL;",
    ));
    // Dropping the predicate entirely is also a different index.
    assert_invalid(&v2_candidate_with_index(
        "ix_repository_audit_operation",
        "CREATE INDEX ix_repository_audit_operation ON audit_events(operation_id);",
    ));
}

#[test]
fn c1c_r1_07_wrong_index_uniqueness_columns_or_ordering_is_rejected() {
    assert_invalid(&v2_candidate_with_index(
        "ix_repository_audit_request",
        "CREATE UNIQUE INDEX ix_repository_audit_request ON audit_events(request_id);",
    ));
    assert_invalid(&v2_candidate_with_index(
        "ix_repository_audit_occurred",
        "CREATE INDEX ix_repository_audit_occurred ON audit_events(audit_id, occurred_at);",
    ));
    assert_invalid(&v2_candidate_with_index(
        "ix_repository_audit_target",
        "CREATE INDEX ix_repository_audit_target \
         ON audit_events(target_kind, target_id, occurred_at DESC);",
    ));
    assert_invalid(&v2_candidate_with_index(
        "ix_repository_audit_request",
        "CREATE INDEX ix_repository_audit_request ON audit_events(request_id COLLATE NOCASE);",
    ));
}

#[test]
fn c1c_r1_08_unexpected_application_view_or_object_is_rejected() {
    let view = initialized();
    view.execute_batch("CREATE VIEW audit_summary AS SELECT COUNT(*) AS n FROM audit_events;")
        .expect("extra view");
    assert_invalid(&view);

    let table = initialized();
    table
        .execute_batch("CREATE TABLE extra(data TEXT);")
        .expect("extra table");
    assert_invalid(&table);

    let trigger = initialized();
    trigger
        .execute_batch(
            "CREATE TRIGGER extra_trigger AFTER INSERT ON audit_events BEGIN SELECT 1; END;",
        )
        .expect("extra trigger");
    assert_invalid(&trigger);

    let index = initialized();
    index
        .execute_batch("CREATE INDEX extra_index ON audit_events(event_type);")
        .expect("extra index");
    assert_invalid(&index);

    let legacy_view = legacy_candidate(SCHEMA_V1);
    legacy_view
        .execute_batch("CREATE VIEW legacy_view AS SELECT 1;")
        .expect("legacy view");
    assert_invalid(&legacy_view);

    let extra_column = legacy_candidate(SCHEMA_V1);
    extra_column
        .execute_batch("ALTER TABLE users ADD COLUMN extra TEXT;")
        .expect("extra column");
    assert_invalid(&extra_column);
}

#[test]
fn c1c_r1_09_altered_legacy_column_types_and_missing_primary_key_are_rejected() {
    assert_invalid(&legacy_candidate(&altered_legacy_schema(
        "user_id TEXT PRIMARY KEY,",
        "user_id BLOB PRIMARY KEY,",
    )));
    assert_invalid(&legacy_candidate(&altered_legacy_schema(
        "user_id TEXT PRIMARY KEY,",
        "user_id TEXT,",
    )));
    // Foreign keys are part of the table definition too.
    assert_invalid(&legacy_candidate(&altered_legacy_schema(
        "proposal_id TEXT NOT NULL REFERENCES proposals(proposal_id),",
        "proposal_id TEXT NOT NULL,",
    )));
    assert_invalid(&legacy_candidate(&altered_legacy_schema(
        "CREATE TABLE IF NOT EXISTS users(
    user_id TEXT PRIMARY KEY,
    principal_id TEXT NOT NULL UNIQUE,
    display_name TEXT,
    status TEXT NOT NULL CHECK(status IN ('active','disabled')),
    created_at TEXT NOT NULL
);",
        "CREATE TABLE users(
    user_id BLOB,
    principal_id BLOB,
    display_name BLOB,
    status BLOB,
    created_at BLOB
);",
    )));
}

#[test]
fn c1c_r1_10_missing_required_nullability_or_uniqueness_is_rejected() {
    assert_invalid(&v2_candidate_with(
        "request_id TEXT NOT NULL CHECK(",
        "request_id TEXT CHECK(",
    ));
    assert_invalid(&v2_candidate_with(
        "repository_id TEXT NOT NULL UNIQUE CHECK(",
        "repository_id TEXT NOT NULL CHECK(",
    ));
    assert_invalid(&legacy_candidate(&altered_legacy_schema(
        "principal_id TEXT NOT NULL UNIQUE",
        "principal_id TEXT NOT NULL",
    )));
    assert_invalid(&legacy_candidate(&altered_legacy_schema(
        "    status TEXT NOT NULL CHECK(status IN ('active','disabled')),
    created_at TEXT NOT NULL
);",
        "    status TEXT NOT NULL CHECK(status IN ('active','disabled')),
    created_at TEXT
);",
    )));
    // STRICT is part of the v2 table definition.
    assert_invalid(&v2_candidate_with(
        "CHECK(repository_id <> workspace_id)\n) STRICT;",
        "CHECK(repository_id <> workspace_id)\n);",
    ));
}

#[test]
fn c1c_r1_11_unsupported_and_version_zero_behavior_is_preserved() {
    // A complete v2 schema with a future version is unsupported, never adopted.
    let future = schema_only();
    future
        .execute_batch("PRAGMA user_version = 3;")
        .expect("claim future");
    assert_eq!(
        classify_schema(&future).expect("classify future"),
        SchemaCompatibility::Unsupported(3)
    );
    assert_eq!(user_version(&future), 3);

    // A complete v2 schema with version zero is unrecognized, never fresh.
    let zero = schema_only();
    assert_eq!(
        classify_schema(&zero).expect("classify zero"),
        SchemaCompatibility::Unrecognized
    );
    assert_eq!(user_version(&zero), 0);

    // A legacy-looking schema with version zero is unrecognized too.
    let legacy_zero = legacy_candidate(SCHEMA_V1);
    legacy_zero
        .execute_batch("PRAGMA user_version = 0;")
        .expect("zero version");
    assert_eq!(
        classify_schema(&legacy_zero).expect("classify legacy zero"),
        SchemaCompatibility::Unrecognized
    );
    assert_eq!(user_version(&legacy_zero), 0);
}

#[test]
fn c1c_r1_12_repeated_inspection_preserves_malformed_candidate() {
    let root = crate::test_support::TestRoot::create("compat-malformed");
    let path = root.path().join("operational.sqlite3");
    {
        let conn = Connection::open(&path).expect("open");
        conn.execute_batch(SCHEMA_V1).expect("legacy schema");
        conn.execute_batch(
            "DROP TABLE users;
             CREATE TABLE users(
                 user_id BLOB,
                 principal_id BLOB,
                 display_name BLOB,
                 status BLOB,
                 created_at BLOB
             );
             PRAGMA user_version = 1;
             PRAGMA journal_mode = DELETE;",
        )
        .expect("malformed legacy fixture");
        conn.execute(
            "INSERT INTO audit_events(
                 audit_id, occurred_at, event_type, request_id, user_id,
                 workspace_id, result
             ) VALUES ('audit-1', '2026-12-18T12:00:00Z', 'test', 'request-1', \
                       'user-1', 'workspace-1', 'success')",
            [],
        )
        .expect("application data");
    }
    let before = file_digest(&path);
    let before_schema = {
        let conn = Connection::open(&path).expect("open");
        sqlite_master_rows(&conn)
    };
    {
        let conn = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("read-only connection");
        assert_invalid(&conn);
        assert_invalid(&conn);
        let journal: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal mode");
        assert_eq!(journal, "delete");
        assert_eq!(sqlite_master_rows(&conn), before_schema);
        assert_eq!(user_version(&conn), 1);
        let audits: i64 = conn
            .query_row("SELECT COUNT(*) FROM audit_events", [], |row| row.get(0))
            .expect("audit rows");
        assert_eq!(audits, 1);
    }
    assert_eq!(file_digest(&path), before, "inspection must not mutate");

    // The same guarantee for a malformed v2 candidate carrying data.
    let v2 = v2_candidate_with_trigger(
        "repository_audit_no_delete",
        "CREATE TRIGGER repository_audit_no_delete BEFORE DELETE ON audit_events
         BEGIN SELECT 1; END;",
    );
    v2.execute(
        "INSERT INTO audit_events(
             audit_id, occurred_at, event_type, request_id, target_kind,
             target_id, result, details
         ) VALUES ('audit-1', '2026-12-18T12:00:00Z', 'test', 'request-1', \
                   'repository', 'target-1', 'success', '{}')",
        [],
    )
    .expect("v2 application data");
    let before_schema = sqlite_master_rows(&v2);
    let before_identity = identity_values(&v2);
    let before_audit = audit_count(&v2);
    assert_invalid(&v2);
    assert_invalid(&v2);
    assert_eq!(sqlite_master_rows(&v2), before_schema);
    assert_eq!(identity_values(&v2), before_identity);
    assert_eq!(audit_count(&v2), before_audit);
    assert_eq!(user_version(&v2), 2);
}

// -- MA-IMP-05A-2A: physical repository path validation ----------------------

/// Creates the exact physical layout under one deployment root.
fn physical_layout(deployment: &Path, repository_id: &str) -> PathBuf {
    let root = deployment.join("repositories").join(repository_id);
    std::fs::create_dir_all(root.join(".state")).expect("layout directories");
    std::fs::write(
        root.join(".state").join("repository.sqlite3"),
        b"not a database",
    )
    .expect("layout database file");
    root
}

fn path_reason(result: Result<ValidatedRepositoryPaths, RepositoryError>) -> PathValidationError {
    match result {
        Err(RepositoryError::InvalidPath(reason)) => reason,
        other => panic!("expected a typed path error, got {other:?}"),
    }
}

fn chain_reason(result: Result<(), RepositoryError>) -> PathValidationError {
    match result {
        Err(RepositoryError::InvalidPath(reason)) => reason,
        other => panic!("expected a typed path error, got {other:?}"),
    }
}

/// Recursive inventory of one subtree: relative path, length, SHA-256.
pub(super) fn tree_inventory(root: &Path) -> Vec<(String, u64, Vec<u8>)> {
    fn walk(base: &Path, current: &Path, out: &mut Vec<(String, u64, Vec<u8>)>) {
        let mut entries: Vec<PathBuf> = std::fs::read_dir(current)
            .expect("read inventory directory")
            .map(|entry| entry.expect("inventory entry").path())
            .collect();
        entries.sort();
        for entry in entries {
            let metadata = std::fs::symlink_metadata(&entry).expect("inventory metadata");
            if metadata.is_dir() {
                walk(base, &entry, out);
            } else {
                let relative = entry
                    .strip_prefix(base)
                    .expect("relative inventory path")
                    .to_string_lossy()
                    .replace('\\', "/");
                let bytes = std::fs::read(&entry).expect("inventory bytes");
                out.push((relative, metadata.len(), Sha256::digest(&bytes).to_vec()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out
}

#[test]
fn p01_valid_binding_and_layout_validate() {
    let fixture = BindingFixture::create("paths-valid");
    let binding = fixture.binding();
    let root = physical_layout(fixture.deployment_root(), binding.repository_id());

    let validated = validate_repository_paths(&binding, fixture.deployment_root())
        .expect("valid authority-generated layout");

    assert_eq!(
        validated.repository_root(),
        std::fs::canonicalize(&root).expect("canonical root")
    );
    assert_eq!(
        validated.state_directory(),
        std::fs::canonicalize(root.join(".state")).expect("canonical state")
    );
    assert_eq!(
        validated.database(),
        std::fs::canonicalize(root.join(".state").join("repository.sqlite3"))
            .expect("canonical database")
    );
    // Diagnostics stay opaque about the filesystem layout.
    let debug = format!("{validated:?}");
    assert!(debug.contains("<validated>"));
    assert!(!debug.contains("repository.sqlite3"));
}

#[test]
fn p02_wrong_deployment_is_rejected_before_filesystem_inspection() {
    let fixture = BindingFixture::create("paths-deployment");
    let binding = fixture.binding();
    let unrelated = crate::test_support::TestRoot::create("paths-unrelated");

    let error = validate_repository_paths(&binding, unrelated.path())
        .expect_err("another deployment must not validate");

    assert!(matches!(
        error,
        RepositoryError::BindingMismatch("deployment")
    ));
    // No layout exists under the unrelated root. A filesystem check would
    // have produced a path error instead.
}

#[test]
fn p03_missing_components_are_rejected_independently() {
    for missing in ["repositories", "root", "state", "database"] {
        let fixture = BindingFixture::create(&format!("paths-missing-{missing}"));
        let binding = fixture.binding();
        let root = physical_layout(fixture.deployment_root(), binding.repository_id());
        match missing {
            "repositories" => {
                std::fs::remove_dir_all(fixture.deployment_root().join("repositories"))
            }
            "root" => std::fs::remove_dir_all(&root),
            "state" => std::fs::remove_dir_all(root.join(".state")),
            _ => std::fs::remove_file(root.join(".state").join("repository.sqlite3")),
        }
        .expect("remove component");

        assert_eq!(
            path_reason(validate_repository_paths(
                &binding,
                fixture.deployment_root()
            )),
            PathValidationError::MissingComponent,
            "missing {missing}"
        );
    }
}

#[test]
fn p04_wrong_component_types_are_rejected() {
    for wrong in ["repositories", "root", "state", "database"] {
        let fixture = BindingFixture::create(&format!("paths-type-{wrong}"));
        let binding = fixture.binding();
        let deployment = fixture.deployment_root();
        let root = physical_layout(deployment, binding.repository_id());
        let expected = match wrong {
            "repositories" => {
                std::fs::remove_dir_all(deployment.join("repositories")).expect("remove");
                std::fs::write(deployment.join("repositories"), b"file").expect("file");
                PathValidationError::NotADirectory
            }
            "root" => {
                std::fs::remove_dir_all(&root).expect("remove");
                std::fs::write(&root, b"file").expect("file");
                PathValidationError::NotADirectory
            }
            "state" => {
                std::fs::remove_dir_all(root.join(".state")).expect("remove");
                std::fs::write(root.join(".state"), b"file").expect("file");
                PathValidationError::NotADirectory
            }
            _ => {
                std::fs::remove_file(root.join(".state").join("repository.sqlite3"))
                    .expect("remove");
                std::fs::create_dir(root.join(".state").join("repository.sqlite3"))
                    .expect("directory");
                PathValidationError::NotARegularFile
            }
        };

        assert_eq!(
            path_reason(validate_repository_paths(&binding, deployment)),
            expected,
            "wrong {wrong}"
        );
    }
}

#[cfg(unix)]
#[test]
fn p05_symlinked_components_are_rejected() {
    use std::os::unix::fs::symlink;

    for case in ["repositories", "root", "state", "database"] {
        let fixture = BindingFixture::create(&format!("paths-link-{case}"));
        let binding = fixture.binding();
        let deployment = fixture.deployment_root();
        let root = physical_layout(deployment, binding.repository_id());
        match case {
            "repositories" => {
                let real = deployment.join("real-repositories");
                std::fs::rename(deployment.join("repositories"), &real).expect("move");
                symlink(&real, deployment.join("repositories")).expect("link");
            }
            "root" => {
                let real = deployment.join("real-root");
                std::fs::rename(&root, &real).expect("move");
                symlink(&real, &root).expect("link");
            }
            "state" => {
                let real = root.join("real-state");
                std::fs::rename(root.join(".state"), &real).expect("move");
                symlink(&real, root.join(".state")).expect("link");
            }
            _ => {
                let database = root.join(".state").join("repository.sqlite3");
                let real = root.join(".state").join("real.sqlite3");
                std::fs::rename(&database, &real).expect("move");
                symlink(&real, &database).expect("link");
            }
        }

        assert_eq!(
            path_reason(validate_repository_paths(&binding, deployment)),
            PathValidationError::RedirectedComponent,
            "symlinked {case}"
        );
    }
}

#[cfg(unix)]
#[test]
fn p05b_dangling_database_link_is_rejected() {
    use std::os::unix::fs::symlink;

    let fixture = BindingFixture::create("paths-dangling");
    let binding = fixture.binding();
    let deployment = fixture.deployment_root();
    let root = physical_layout(deployment, binding.repository_id());
    let database = root.join(".state").join("repository.sqlite3");
    std::fs::remove_file(&database).expect("remove");
    symlink(root.join(".state").join("absent.sqlite3"), &database).expect("dangling link");

    assert_eq!(
        path_reason(validate_repository_paths(&binding, deployment)),
        PathValidationError::RedirectedComponent
    );
}

#[cfg(unix)]
#[test]
fn p06_sibling_prefix_redirection_is_rejected() {
    use std::os::unix::fs::symlink;

    let fixture = BindingFixture::create("paths-sibling");
    let binding = fixture.binding();
    let deployment = fixture.deployment_root();
    let root = physical_layout(deployment, binding.repository_id());
    // A sibling directory whose name shares the deployment's string prefix.
    let sibling = PathBuf::from(format!("{}-sibling", deployment.display()));
    let sibling_root = sibling.join("repositories").join(binding.repository_id());
    std::fs::create_dir_all(sibling_root.join(".state")).expect("sibling layout");
    std::fs::write(sibling_root.join(".state").join("repository.sqlite3"), b"x")
        .expect("sibling database");
    std::fs::remove_dir_all(&root).expect("remove root");
    symlink(&sibling_root, &root).expect("sibling link");

    let reason = path_reason(validate_repository_paths(&binding, deployment));
    std::fs::remove_dir_all(&sibling).expect("cleanup sibling");
    // The sibling-prefix path is never accepted.
    assert_eq!(reason, PathValidationError::RedirectedComponent);
}

#[test]
fn p07_malformed_references_are_rejected() {
    for value in [
        "",
        ".",
        "..",
        "a/b",
        "a\\b",
        "C:",
        "trailing.",
        " leading",
        "nul\0",
        "a:b",
    ] {
        assert_eq!(
            chain_reason(validate_reference_component(value)),
            PathValidationError::MalformedReference,
            "{value:?}"
        );
    }
    // Platform-reserved names are rejected only where they are unsafe.
    #[cfg(windows)]
    assert_eq!(
        chain_reason(validate_reference_component("con")),
        PathValidationError::MalformedReference
    );
    #[cfg(not(windows))]
    assert!(validate_reference_component("con").is_ok());
    assert!(validate_reference_component("01a28e8f-a204-7cb3-b51a-39e353b95479").is_ok());
}

#[cfg(unix)]
#[test]
fn p08_unreadable_metadata_fails_closed() {
    use std::os::unix::fs::PermissionsExt;

    struct Restore(PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
    }

    let fixture = BindingFixture::create("paths-permissions");
    let binding = fixture.binding();
    let deployment = fixture.deployment_root();
    physical_layout(deployment, binding.repository_id());
    let repositories = deployment.join("repositories");
    std::fs::set_permissions(&repositories, std::fs::Permissions::from_mode(0o000))
        .expect("remove permissions");
    let _restore = Restore(repositories);

    assert_eq!(
        path_reason(validate_repository_paths(&binding, deployment)),
        PathValidationError::MetadataUnavailable
    );
}

#[test]
fn p10_repeated_validation_preserves_the_filesystem() {
    let fixture = BindingFixture::create("paths-repeat");
    let binding = fixture.binding();
    let root = physical_layout(fixture.deployment_root(), binding.repository_id());
    let before = tree_inventory(&root);

    let first = validate_repository_paths(&binding, fixture.deployment_root()).expect("first");
    let second = validate_repository_paths(&binding, fixture.deployment_root()).expect("second");

    assert_eq!(first.database(), second.database());
    assert_eq!(tree_inventory(&root), before);
}

#[cfg(unix)]
#[test]
fn p11_deployment_chain_rejects_relative_traversal_and_links() {
    use std::os::unix::fs::symlink;

    assert_eq!(
        chain_reason(verified_chain(
            Path::new("relative/path"),
            Expected::Directory
        )),
        PathValidationError::InvalidDeploymentRoot
    );
    assert_eq!(
        chain_reason(verified_chain(
            Path::new("/tmp/../etc"),
            Expected::Directory
        )),
        PathValidationError::MalformedReference
    );

    let root = crate::test_support::TestRoot::create("paths-chain");
    let real = root.path().join("real");
    std::fs::create_dir_all(&real).expect("real chain directory");
    let link = root.path().join("link");
    symlink(&real, &link).expect("chain link");
    assert_eq!(
        chain_reason(verified_chain(&link, Expected::Directory)),
        PathValidationError::RedirectedComponent
    );
}

// -- MA-IMP-05A-2B-1: existing-only repository writer lock -------------------

/// The 2A layout plus the pre-existing lock directory and lock file.
pub(super) fn locked_layout(deployment: &Path, repository_id: &str) -> PathBuf {
    let root = physical_layout(deployment, repository_id);
    let locks = root.join(".state").join("locks");
    std::fs::create_dir_all(&locks).expect("lock directory");
    std::fs::write(locks.join("writer.lock"), b"lock").expect("lock file");
    root
}

fn lock_error(result: Result<RepositoryWriterLock, RepositoryError>) -> RepositoryError {
    result.expect_err("expected a lock error")
}

/// Owns one spawned helper process and always kills and reaps it.
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Spawns the helper test in its own process and waits for bounded readiness.
fn spawn_lock_child(root: &Path, markers: &Path, tag: &str) -> (ChildGuard, PathBuf) {
    let ready = markers.join(format!("ready-{tag}"));
    let release = markers.join(format!("release-{tag}"));
    let child = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "repository::tests::child_process_lock_helper",
            "--ignored",
            "--nocapture",
        ])
        .env("MA_LOCK_CHILD_ROOT", root)
        .env("MA_LOCK_CHILD_READY", &ready)
        .env("MA_LOCK_CHILD_RELEASE", &release)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn lock child");
    let guard = ChildGuard(child);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !ready.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "helper child never became ready"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    (guard, release)
}

/// Child-process helper. Runs only when a parent test invokes it explicitly.
#[test]
#[ignore = "spawned by the writer-lock contention tests"]
fn child_process_lock_helper() {
    use fs2::FileExt;
    let root = std::env::var("MA_LOCK_CHILD_ROOT").expect("child root");
    let ready = std::env::var("MA_LOCK_CHILD_READY").expect("child ready marker");
    let release = std::env::var("MA_LOCK_CHILD_RELEASE").expect("child release marker");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(
            Path::new(&root)
                .join(".state")
                .join("locks")
                .join("writer.lock"),
        )
        .expect("child lock file");
    file.try_lock_exclusive().expect("child exclusive lock");
    std::fs::write(&ready, b"ready").expect("child ready");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !Path::new(&release).exists() {
        if std::time::Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn b01_valid_binding_and_existing_layout_acquire() {
    let fixture = BindingFixture::create("lock-valid");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());

    let held = acquire_repository_writer_lock(&binding, fixture.deployment()).expect("lock");

    assert_eq!(
        held.repository_root(),
        std::fs::canonicalize(&root).expect("canonical root")
    );
    assert_eq!(
        held.database(),
        std::fs::canonicalize(root.join(".state").join("repository.sqlite3"))
            .expect("canonical database")
    );
    let debug = format!("{held:?}");
    assert!(debug.contains("<held>"));
    assert!(!debug.contains("writer.lock"));
    assert!(!debug.contains("repository.sqlite3"));
}

#[test]
fn b02_wrong_deployment_is_rejected_before_filesystem_inspection() {
    let fixture = BindingFixture::create("lock-deployment");
    let binding = fixture.binding();
    let unrelated = crate::test_support::TestRoot::create("lock-unrelated");
    let _env_lock = ENV_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _root = EnvGuard::set(
        DEPLOYMENT_ROOT_ENV,
        unrelated.path().to_str().expect("utf-8 path"),
    );
    let deployment = DeploymentRoot::from_environment().expect("deployment");

    let error = lock_error(acquire_repository_writer_lock(&binding, &deployment));

    assert!(matches!(
        error,
        RepositoryError::BindingMismatch("deployment")
    ));
}

#[test]
fn b03_b04_missing_root_and_database_are_rejected() {
    for missing in ["root", "database"] {
        let fixture = BindingFixture::create(&format!("lock-missing-{missing}"));
        let binding = fixture.binding();
        let root = locked_layout(fixture.deployment_root(), binding.repository_id());
        if missing == "root" {
            std::fs::remove_dir_all(&root).expect("remove root");
        } else {
            std::fs::remove_file(root.join(".state").join("repository.sqlite3"))
                .expect("remove db");
        }

        assert_eq!(
            path_reason(validate_repository_paths(
                &binding,
                fixture.deployment_root()
            )),
            PathValidationError::MissingComponent,
            "missing {missing}"
        );
    }
}

#[test]
fn b05_b06_missing_lock_components_are_rejected_without_creation() {
    let fixture = BindingFixture::create("lock-missing-directory");
    let binding = fixture.binding();
    let root = physical_layout(fixture.deployment_root(), binding.repository_id());
    let locks = root.join(".state").join("locks");

    let error = lock_error(acquire_repository_writer_lock(
        &binding,
        fixture.deployment(),
    ));
    assert!(matches!(
        error,
        RepositoryError::InvalidPath(PathValidationError::MissingComponent)
    ));
    assert!(
        !locks.exists(),
        "acquisition must never create the lock directory"
    );

    std::fs::create_dir_all(&locks).expect("lock directory");
    let error = lock_error(acquire_repository_writer_lock(
        &binding,
        fixture.deployment(),
    ));
    assert!(matches!(
        error,
        RepositoryError::InvalidPath(PathValidationError::MissingComponent)
    ));
    assert!(
        !locks.join("writer.lock").exists(),
        "acquisition must never create the lock file"
    );
}

#[cfg(unix)]
#[test]
fn b07_unsafe_lock_components_are_rejected() {
    use std::os::unix::fs::symlink;

    let fixture = BindingFixture::create("lock-unsafe-directory");
    let binding = fixture.binding();
    let root = physical_layout(fixture.deployment_root(), binding.repository_id());
    let state = root.join(".state");
    std::fs::create_dir_all(state.join("real-locks")).expect("real locks");
    symlink(state.join("real-locks"), state.join("locks")).expect("locks link");
    assert!(matches!(
        lock_error(acquire_repository_writer_lock(
            &binding,
            fixture.deployment()
        )),
        RepositoryError::InvalidPath(PathValidationError::RedirectedComponent)
    ));

    let fixture = BindingFixture::create("lock-unsafe-file");
    let binding = fixture.binding();
    let root = physical_layout(fixture.deployment_root(), binding.repository_id());
    let locks = root.join(".state").join("locks");
    std::fs::create_dir_all(&locks).expect("lock directory");
    std::fs::write(locks.join("real.lock"), b"x").expect("real lock");
    symlink(locks.join("real.lock"), locks.join("writer.lock")).expect("lock link");
    assert!(matches!(
        lock_error(acquire_repository_writer_lock(
            &binding,
            fixture.deployment()
        )),
        RepositoryError::InvalidPath(PathValidationError::RedirectedComponent)
    ));

    let fixture = BindingFixture::create("lock-wrong-type");
    let binding = fixture.binding();
    let root = physical_layout(fixture.deployment_root(), binding.repository_id());
    std::fs::create_dir_all(root.join(".state").join("locks").join("writer.lock"))
        .expect("directory named like the lock");
    assert!(matches!(
        lock_error(acquire_repository_writer_lock(
            &binding,
            fixture.deployment()
        )),
        RepositoryError::InvalidPath(PathValidationError::NotARegularFile)
    ));
}

#[test]
fn b08_detectable_lock_replacement_is_rejected_and_released() {
    let fixture = BindingFixture::create("lock-replaced");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());

    let mut hook = |path: &Path| {
        std::fs::rename(path, path.with_extension("old")).expect("move held lock");
        std::fs::write(path, b"replacement").expect("replacement lock");
    };
    let error = lock_error(acquire_with_hook(&binding, fixture.deployment(), &mut hook));

    assert!(matches!(error, RepositoryError::LockChanged));
    // B1-R1-03: the renamed ORIGINAL file is independently acquirable with a
    // nonblocking exclusive OS lock, so the failed acquisition released the
    // guard it held on that file.
    {
        use fs2::FileExt;
        let original = root.join(".state").join("locks").join("writer.old");
        let original_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&original)
            .expect("open renamed original lock");
        original_file
            .try_lock_exclusive()
            .expect("the original lock was released");
        original_file.unlock().expect("unlock original");
    }
    // The replacement file remains a functional lock location.
    acquire_repository_writer_lock(&binding, fixture.deployment()).expect("reacquire");
}

#[test]
fn b08b_database_replacement_at_the_same_path_is_rejected() {
    let fixture = BindingFixture::create("lock-database-replaced");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let database = root.join(".state").join("repository.sqlite3");
    let moved = database.with_extension("old");
    let before = std::fs::canonicalize(&database).expect("canonical database");

    let mut hook = |_path: &Path| {
        std::fs::rename(&database, &moved).expect("move held database");
        std::fs::write(&database, b"not a database").expect("replacement database");
    };
    let error = lock_error(acquire_with_hook(&binding, fixture.deployment(), &mut hook));

    assert!(matches!(error, RepositoryError::LockChanged));
    // The canonical location is unchanged, so path equality alone cannot
    // distinguish the replacement. Only physical identity can.
    assert_eq!(
        std::fs::canonicalize(&database).expect("canonical after"),
        before
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let original = std::fs::metadata(&moved).expect("original metadata");
        let replacement = std::fs::metadata(&database).expect("replacement metadata");
        assert_ne!(
            (original.dev(), original.ino()),
            (replacement.dev(), replacement.ino()),
            "the replacement must have a different device/inode"
        );
    }
    // The failed acquisition released its guard.
    acquire_repository_writer_lock(&binding, fixture.deployment()).expect("reacquire");
}

#[cfg(unix)]
#[test]
fn b08c_lock_directory_replacement_is_rejected_and_original_released() {
    let fixture = BindingFixture::create("lock-directory-replaced");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let state = root.join(".state");
    let locks = state.join("locks");
    let original = state.join("locks-old");

    // The replacement directory hard-links the same lock file, so the lock
    // file identity is unchanged and only the directory identity differs.
    let mut hook = |_path: &Path| {
        std::fs::rename(&locks, &original).expect("move held lock directory");
        std::fs::create_dir_all(&locks).expect("replacement lock directory");
        std::fs::hard_link(original.join("writer.lock"), locks.join("writer.lock"))
            .expect("replacement lock link");
    };
    let error = lock_error(acquire_with_hook(&binding, fixture.deployment(), &mut hook));

    assert!(matches!(error, RepositoryError::LockChanged));
    // B1-R1-03: the renamed ORIGINAL directory's lock file is independently
    // acquirable, so the failed acquisition released the OS lock it held.
    {
        use fs2::FileExt;
        let original_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(original.join("writer.lock"))
            .expect("open original lock");
        original_file
            .try_lock_exclusive()
            .expect("the original lock was released");
        original_file.unlock().expect("unlock original");
    }
    // The replacement location stays functional.
    acquire_repository_writer_lock(&binding, fixture.deployment()).expect("reacquire replacement");
}

#[test]
fn b09_b10_b12_b15_exclusive_contention_and_drop_reopen() {
    let fixture = BindingFixture::create("lock-exclusive");
    let binding = fixture.binding();
    locked_layout(fixture.deployment_root(), binding.repository_id());

    // An existing unlocked file is accepted.
    let held = acquire_repository_writer_lock(&binding, fixture.deployment()).expect("first");

    // A second acquisition in the same process is rejected promptly.
    assert!(matches!(
        lock_error(acquire_repository_writer_lock(
            &binding,
            fixture.deployment()
        )),
        RepositoryError::WriterBusy
    ));

    drop(held);
    acquire_repository_writer_lock(&binding, fixture.deployment()).expect("reopen after drop");
}

#[test]
fn b11_b12_independent_process_contention_then_release() {
    let fixture = BindingFixture::create("lock-process");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let markers = fixture.deployment_root().join("contention");
    std::fs::create_dir_all(&markers).expect("markers");
    let (mut child, release) = spawn_lock_child(&root, &markers, "graceful");

    assert!(matches!(
        lock_error(acquire_repository_writer_lock(
            &binding,
            fixture.deployment()
        )),
        RepositoryError::WriterBusy
    ));

    std::fs::write(&release, b"release").expect("release child");
    // The child exits normally and the OS lock goes with it.
    assert!(child.0.wait().expect("child exit").success());
    acquire_repository_writer_lock(&binding, fixture.deployment()).expect("reopen after child");
}

#[test]
fn b16_process_termination_releases_the_os_lock() {
    let fixture = BindingFixture::create("lock-termination");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let markers = fixture.deployment_root().join("termination");
    std::fs::create_dir_all(&markers).expect("markers");
    let (mut child, _release) = spawn_lock_child(&root, &markers, "terminate");

    assert!(matches!(
        lock_error(acquire_repository_writer_lock(
            &binding,
            fixture.deployment()
        )),
        RepositoryError::WriterBusy
    ));

    // Forced termination is the scenario under test, not graceful cleanup.
    child.0.kill().expect("kill child");
    let _ = child.0.wait();
    acquire_repository_writer_lock(&binding, fixture.deployment())
        .expect("the OS released the lock after process death");
}

#[test]
fn b30_acquisition_preserves_the_filesystem_inventory() {
    let fixture = BindingFixture::create("lock-inventory");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let before = tree_inventory(&root);

    let held = acquire_repository_writer_lock(&binding, fixture.deployment()).expect("lock");
    let during = tree_inventory(&root);
    drop(held);
    let after = tree_inventory(&root);

    assert_eq!(during, before);
    assert_eq!(after, before);
}

// -- MA-IMP-05A-2B-2: trusted existing SQLite repository opening --------------

/// The database path under one locked layout root.
pub(super) fn database_path(root: &Path) -> PathBuf {
    root.join(".state").join("repository.sqlite3")
}

/// Writes a fresh initialized FoundationV2 database at one path.
pub(super) fn write_v2_database(path: &Path, record: &RepositoryIdentityRecord) {
    if path.exists() {
        std::fs::remove_file(path).expect("remove placeholder database");
    }
    let mut conn = Connection::open(path).expect("create database");
    initialize_operational_v2(&mut conn, record).expect("initialize v2");
    drop(conn);
}

/// The 2B-1 locked layout with a real FoundationV2 database whose identity row
/// matches the binding.
pub(super) fn opened_layout(
    fixture: &BindingFixture,
    binding: &VerifiedRepositoryBinding,
) -> (PathBuf, RepositoryIdentityRecord) {
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let record = fixture.record(binding);
    write_v2_database(&database_path(&root), &record);
    (root, record)
}

fn open_error(result: Result<OpenedRepository, RepositoryError>) -> RepositoryError {
    result.expect_err("expected an opening error")
}

fn assert_inventory(root: &Path, before: &[(String, u64, Vec<u8>)]) {
    assert_eq!(tree_inventory(root).as_slice(), before);
}

/// The writer lock can be acquired again, so the failed or dropped open
/// released it.
fn assert_lock_released(fixture: &BindingFixture, binding: &VerifiedRepositoryBinding) {
    let relocked =
        acquire_repository_writer_lock(binding, fixture.deployment()).expect("lock released");
    drop(relocked);
}

fn assert_redacted(error: &RepositoryError, forbidden: &str) {
    for text in [format!("{error}"), format!("{error:?}")] {
        assert!(
            !text.contains(forbidden),
            "the diagnostic disclosed a path: {text}"
        );
    }
}

#[test]
fn o01_valid_foundation_opens_holds_and_releases() {
    let fixture = BindingFixture::create("opening-valid");
    let binding = fixture.binding();
    let (root, record) = opened_layout(&fixture, &binding);
    let before = tree_inventory(&root);

    let opened = open_existing_repository(&binding, fixture.deployment()).expect("open");
    assert_eq!(opened.repository_id(), binding.repository_id());
    let identity = opened.identity();
    assert_eq!(identity.repository_id(), binding.repository_id());
    assert_eq!(identity.owner_user_id(), binding.owner_user_id());
    assert_eq!(identity.owner_principal_id(), binding.owner_principal_id());
    assert_eq!(identity.workspace_id(), record.workspace_id());
    assert_eq!(identity.repository_kind(), "user");
    assert_eq!(identity.root_ref(), binding.root_ref());
    assert_eq!(identity.database_ref(), binding.database_ref());
    assert!(identity.is_bound_to_deployment(fixture.deployment_root()));

    // Secret-safe diagnostics: no identity, reference, path, lock file or
    // handle. The explicit accessors above remain the only way to read them.
    let debug = format!("{opened:?}");
    assert!(debug.contains("<verified>"));
    assert!(debug.contains("<read-only>"));
    assert!(debug.contains("<held>"));
    for canary in [
        binding.repository_id(),
        binding.owner_user_id(),
        binding.owner_principal_id(),
        record.workspace_id(),
        binding.root_ref(),
        binding.database_ref(),
    ] {
        assert!(!debug.contains(canary), "the Debug output leaked a value");
    }
    assert!(!debug.contains("writer.lock"));
    assert!(!debug.contains(&root.display().to_string()));
    assert!(!debug.contains(&fixture.deployment_root().display().to_string()));

    // Read-only opening preserves the filesystem exactly.
    assert_inventory(&root, &before);

    // While the value is held the writer lock is held too.
    assert!(matches!(
        lock_error(acquire_repository_writer_lock(
            &binding,
            fixture.deployment()
        )),
        RepositoryError::WriterBusy
    ));

    drop(opened);
    assert_inventory(&root, &before);
    acquire_repository_writer_lock(&binding, fixture.deployment()).expect("released on drop");
}

#[test]
fn o02_trusted_paths_and_contention_are_enforced_before_opening() {
    // A binding resolved against another deployment is rejected first.
    let fixture = BindingFixture::create("opening-deployment");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    {
        let _env_lock = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let unrelated = crate::test_support::TestRoot::create("opening-unrelated");
        let _root = EnvGuard::set(
            DEPLOYMENT_ROOT_ENV,
            unrelated.path().to_str().expect("utf-8 path"),
        );
        let deployment = DeploymentRoot::from_environment().expect("deployment");
        let error = open_error(open_existing_repository(&binding, &deployment));
        assert!(matches!(
            error,
            RepositoryError::BindingMismatch("deployment")
        ));
        assert_redacted(&error, &unrelated.path().display().to_string());
    }

    // A missing database is rejected by the accepted path validator.
    let fixture = BindingFixture::create("opening-missing-database");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    std::fs::remove_file(database_path(&root)).expect("remove database");
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::InvalidPath(PathValidationError::MissingComponent)
    ));

    // A missing lock file is rejected without creating it.
    let fixture = BindingFixture::create("opening-missing-lock");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let lock_file = root.join(".state").join("locks").join("writer.lock");
    std::fs::remove_file(&lock_file).expect("remove lock file");
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::InvalidPath(PathValidationError::MissingComponent)
    ));
    assert!(!lock_file.exists(), "opening must never create the lock");

    // The accepted lock keeps its exclusive, nonblocking behavior.
    let fixture = BindingFixture::create("opening-contention");
    let binding = fixture.binding();
    opened_layout(&fixture, &binding);
    let held = acquire_repository_writer_lock(&binding, fixture.deployment()).expect("hold");
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::WriterBusy
    ));
    drop(held);
    open_existing_repository(&binding, fixture.deployment()).expect("opens after drop");
}

#[test]
fn o03_invalid_and_truncated_databases_are_rejected_and_preserved() {
    let fixture = BindingFixture::create("opening-invalid");
    let binding = fixture.binding();
    let (root, record) = opened_layout(&fixture, &binding);
    let database = database_path(&root);

    // Plain text is not a database.
    std::fs::write(&database, b"not a database").expect("garbage file");
    let before = tree_inventory(&root);
    let error = open_error(open_existing_repository(&binding, fixture.deployment()));
    assert!(matches!(error, RepositoryError::NotADatabase));
    assert_redacted(&error, &root.display().to_string());
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // A valid database cut in half is truncated.
    write_v2_database(&database, &record);
    let bytes = std::fs::read(&database).expect("database bytes");
    std::fs::write(&database, &bytes[..bytes.len() / 2]).expect("truncate database");
    let before = tree_inventory(&root);
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::TruncatedDatabase
    ));
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // An empty file carries no SQLite magic at all.
    std::fs::write(&database, b"").expect("empty file");
    let before = tree_inventory(&root);
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::NotADatabase
    ));
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // A SQLite magic with an impossible page size is not a database.
    write_v2_database(&database, &record);
    let mut bytes = std::fs::read(&database).expect("database bytes");
    bytes[16] = 0;
    bytes[17] = 0;
    std::fs::write(&database, &bytes).expect("bad page size");
    let before = tree_inventory(&root);
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::NotADatabase
    ));
    assert_inventory(&root, &before);
}

#[test]
fn o04_legacy_zero_and_future_versions_are_rejected_and_preserved() {
    // Legacy v1 is preserved, never migrated or opened as a repository.
    let fixture = BindingFixture::create("opening-legacy");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let database = database_path(&root);
    std::fs::remove_file(&database).expect("remove placeholder database");
    {
        let conn = Connection::open(&database).expect("legacy database");
        conn.execute_batch(SCHEMA_V1).expect("legacy schema");
        conn.execute_batch("PRAGMA user_version = 1;")
            .expect("legacy version");
    }
    let before = tree_inventory(&root);
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::UnsupportedSchemaVersion(1)
    ));
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // Version zero is never treated as fresh or adoptable.
    let (root, _record) = opened_layout(&fixture, &binding);
    {
        let conn = Connection::open(database_path(&root)).expect("raw connection");
        conn.execute_batch("PRAGMA user_version = 0;")
            .expect("version zero");
    }
    let before = tree_inventory(&root);
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::UnsupportedSchemaVersion(0)
    ));
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // A future schema version is preserved without adoption.
    let (root, _record) = opened_layout(&fixture, &binding);
    {
        let conn = Connection::open(database_path(&root)).expect("raw connection");
        conn.execute_batch("PRAGMA user_version = 99;")
            .expect("future version");
    }
    let before = tree_inventory(&root);
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::UnsupportedSchemaVersion(99)
    ));
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);
}

#[test]
fn o05_tampered_foundation_and_invalid_identity_are_rejected() {
    // A missing foundation object is a tampered v2.
    let fixture = BindingFixture::create("opening-tampered");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    {
        let conn = Connection::open(database_path(&root)).expect("raw connection");
        conn.execute_batch("DROP INDEX ix_repository_audit_request;")
            .expect("tamper schema");
    }
    let before = tree_inventory(&root);
    let error = open_error(open_existing_repository(&binding, fixture.deployment()));
    assert!(matches!(error, RepositoryError::InvalidSchema(_)));
    assert_redacted(&error, &root.display().to_string());
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // One rejected identity shape per case, on an exact schema.
    let layout_root = |tag: &str| -> (BindingFixture, VerifiedRepositoryBinding, PathBuf) {
        let fixture = BindingFixture::create(tag);
        let binding = fixture.binding();
        let root = locked_layout(fixture.deployment_root(), binding.repository_id());
        (fixture, binding, root)
    };
    // One identity defect applied to a schema-only fixture database.
    type IdentityCase = fn(&Connection, &VerifiedRepositoryBinding);
    let cases: [(&str, IdentityCase); 4] = [
        (
            "missing",
            |conn: &Connection, _binding: &VerifiedRepositoryBinding| {
                let _ = conn;
            },
        ),
        (
            "owner",
            |conn: &Connection, binding: &VerifiedRepositoryBinding| {
                let repository = binding.repository_id();
                let workspace = new_uuid7();
                let root_ref = format!("repositories/{repository}");
                let database_ref = format!("{root_ref}/.state/repository.sqlite3");
                insert_identity(
                    conn,
                    1,
                    repository,
                    &workspace,
                    "user",
                    "",
                    &root_ref,
                    &database_ref,
                    2,
                    CREATED,
                )
                .expect("fixture identity");
            },
        ),
        (
            "layout",
            |conn: &Connection, binding: &VerifiedRepositoryBinding| {
                let repository = binding.repository_id();
                let workspace = new_uuid7();
                let root_ref = format!("repositories/{repository}");
                let database_ref = format!("{root_ref}/.state/repository.sqlite3");
                insert_identity(
                    conn,
                    1,
                    repository,
                    &workspace,
                    "user",
                    binding.owner_user_id(),
                    &root_ref,
                    &database_ref,
                    3,
                    CREATED,
                )
                .expect("fixture identity");
            },
        ),
        (
            "workspace",
            |conn: &Connection, binding: &VerifiedRepositoryBinding| {
                let repository = binding.repository_id();
                let root_ref = format!("repositories/{repository}");
                let database_ref = format!("{root_ref}/.state/repository.sqlite3");
                insert_identity(
                    conn,
                    1,
                    repository,
                    repository,
                    "user",
                    binding.owner_user_id(),
                    &root_ref,
                    &database_ref,
                    2,
                    CREATED,
                )
                .expect("fixture identity");
            },
        ),
    ];
    for (tag, extra) in cases {
        let (fixture, binding, root) = layout_root(&format!("opening-identity-{tag}"));
        let database = database_path(&root);
        std::fs::remove_file(&database).expect("remove placeholder database");
        {
            let conn = Connection::open(&database).expect("identity database");
            conn.execute_batch(&schema_sql()).expect("v2 schema");
            conn.execute_batch("PRAGMA ignore_check_constraints = ON;")
                .expect("relax fixture constraints");
            extra(&conn, &binding);
            conn.execute_batch("PRAGMA user_version = 2;")
                .expect("claim version two");
        }
        let before = tree_inventory(&root);
        let error = open_error(open_existing_repository(&binding, fixture.deployment()));
        assert!(
            matches!(error, RepositoryError::InvalidSchema(_)),
            "{tag} must be rejected, got {error:?}"
        );
        assert_inventory(&root, &before);
        assert_lock_released(&fixture, &binding);
    }
}

#[test]
fn o06_wal_mode_and_recovery_sidecars_are_rejected_and_preserved() {
    // A WAL header is rejected before SQLite opens the file.
    let fixture = BindingFixture::create("opening-wal");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let database = database_path(&root);
    {
        let mut bytes = std::fs::read(&database).expect("database bytes");
        bytes[18] = 2;
        bytes[19] = 2;
        std::fs::write(&database, &bytes).expect("wal header");
    }
    let before = tree_inventory(&root);
    let error = open_error(open_existing_repository(&binding, fixture.deployment()));
    assert!(matches!(error, RepositoryError::WalModeRejected));
    assert_redacted(&error, &root.display().to_string());
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // Each sidecar is rejected, left in place and never modified.
    for suffix in ["-wal", "-shm", "-journal"] {
        let (root, _record) = opened_layout(&fixture, &binding);
        let sidecar = {
            let mut name = database_path(&root).into_os_string();
            name.push(suffix);
            PathBuf::from(name)
        };
        std::fs::write(&sidecar, b"sidecar").expect("sidecar");
        let before = tree_inventory(&root);
        assert!(
            matches!(
                open_error(open_existing_repository(&binding, fixture.deployment())),
                RepositoryError::RecoverySidecarPresent
            ),
            "sidecar {suffix}"
        );
        assert_inventory(&root, &before);
        assert_eq!(
            std::fs::read(&sidecar).expect("sidecar bytes"),
            b"sidecar",
            "the sidecar must never be deleted or rewritten"
        );
        std::fs::remove_file(&sidecar).expect("remove test sidecar");
        assert_lock_released(&fixture, &binding);
    }
}

#[test]
fn o07_database_replacement_during_opening_is_rejected() {
    let fixture = BindingFixture::create("opening-replaced");
    let binding = fixture.binding();
    let (root, record) = opened_layout(&fixture, &binding);
    let database = database_path(&root);
    let before = std::fs::canonicalize(&database).expect("canonical database");

    let mut hook = |path: &Path| {
        // Replace the inspected database with a different valid file at the
        // identical path. Path equality cannot see this; identity can.
        std::fs::rename(path, path.with_extension("old")).expect("move inspected database");
        write_v2_database(path, &record);
    };
    let error = open_error(open_with_hook(&binding, fixture.deployment(), &mut hook));

    assert!(matches!(error, RepositoryError::LockChanged));
    assert_eq!(
        std::fs::canonicalize(&database).expect("canonical after"),
        before,
        "the replacement keeps the same canonical path"
    );
    assert_lock_released(&fixture, &binding);
}

#[test]
fn o08_read_only_connection_rejects_mutation() {
    let fixture = BindingFixture::create("opening-readonly");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let database = database_path(&root);
    let before = file_digest(&database);

    let opened = open_existing_repository(&binding, fixture.deployment()).expect("open");
    let conn = opened.connection();
    assert!(
        conn.execute(
            "INSERT INTO audit_events(audit_id, occurred_at, event_type, request_id,
                 target_kind, target_id, result, details)
             VALUES ('a', '2026-12-18T12:00:00Z', 't', 'r', 'k', 'i', 'success', '{}')",
            [],
        )
        .is_err(),
        "insert must be rejected"
    );
    assert!(
        conn.execute_batch("CREATE TABLE forged(value INTEGER)")
            .is_err(),
        "DDL must be rejected"
    );
    assert!(
        conn.execute_batch("DELETE FROM repository_identity")
            .is_err(),
        "delete must be rejected"
    );
    assert!(
        conn.execute_batch("PRAGMA user_version = 5").is_err(),
        "a persistent setting must be rejected"
    );
    drop(opened);

    assert_eq!(file_digest(&database), before, "the database is unchanged");
    let conn = Connection::open(&database).expect("reopen");
    assert_eq!(
        classify_schema(&conn).expect("classify"),
        SchemaCompatibility::FoundationV2
    );
    assert_eq!(user_version(&conn), 2);
}

#[test]
fn o09_binding_mismatches_are_rejected_and_release_the_lock() {
    // The persisted repository id disagrees with the trusted binding.
    let fixture = BindingFixture::create("opening-repository-mismatch");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let other =
        RepositoryIdentityRecord::new(&new_uuid7(), &new_uuid7(), binding.owner_user_id(), CREATED)
            .expect("other record");
    write_v2_database(&database_path(&root), &other);
    let before = tree_inventory(&root);
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::BindingMismatch("repository_id")
    ));
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // The persisted owner disagrees with the trusted binding.
    let fixture = BindingFixture::create("opening-owner-mismatch");
    let binding = fixture.binding();
    let root = locked_layout(fixture.deployment_root(), binding.repository_id());
    let other = RepositoryIdentityRecord::new(
        binding.repository_id(),
        &new_uuid7(),
        "someone-else",
        CREATED,
    )
    .expect("other record");
    write_v2_database(&database_path(&root), &other);
    let before = tree_inventory(&root);
    assert!(matches!(
        open_error(open_existing_repository(&binding, fixture.deployment())),
        RepositoryError::BindingMismatch("owner_user_id")
    ));
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);
}

#[test]
fn o10_real_sqlite_open_failure_is_typed_and_releases_the_lock() {
    let fixture = BindingFixture::create("opening-open-failure");
    let binding = fixture.binding();
    let (root, _record) = opened_layout(&fixture, &binding);
    let database = database_path(&root);
    let relocated = database.with_extension("gone");
    let original = std::fs::read(&database).expect("database bytes");

    // Preflight succeeds, then the fixture is deliberately changed inside the
    // hook, immediately before SQLite is opened. The inventory taken at that
    // point separates the fixture change from anything the opener does.
    let mut after_hook = None;
    let mut hook = |path: &Path| {
        std::fs::rename(path, path.with_extension("gone")).expect("relocate database");
        after_hook = Some(tree_inventory(&root));
    };
    let error = open_error(open_with_hook(&binding, fixture.deployment(), &mut hook));
    drop(hook);

    // A real sqlite3_open_v2 failure, reported as a typed redacted error.
    assert!(matches!(&error, RepositoryError::ConnectionUnavailable));
    assert_redacted(&error, &root.display().to_string());
    // No implicit database creation at the requested path.
    assert!(
        !database.exists(),
        "the opener must never create the database"
    );
    // The opener added nothing beyond the hook's own relocation.
    assert_inventory(&root, &after_hook.expect("hook inventory"));
    assert_eq!(
        std::fs::read(&relocated).expect("relocated bytes"),
        original,
        "the relocated database is unchanged"
    );
    // The untouched lock file is independently acquirable, so the failed open
    // released its guard even while the database is unavailable.
    {
        use fs2::FileExt;
        let lock_file = root.join(".state").join("locks").join("writer.lock");
        let held = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&lock_file)
            .expect("open writer lock");
        held.try_lock_exclusive()
            .expect("the writer lock was released");
        held.unlock().expect("unlock writer lock");
    }

    // Restoring the fixture makes the repository open again through the
    // accepted lock path.
    std::fs::rename(&relocated, &database).expect("restore database");
    open_existing_repository(&binding, fixture.deployment()).expect("opens after restore");
}

#[test]
fn o11_diagnostics_never_leak_identifiers_paths_or_raw_sqlite_text() {
    let fixture = BindingFixture::create("opening-canaries");
    let binding = fixture.binding();
    let (root, record) = opened_layout(&fixture, &binding);

    // Success canary: the opaque Debug carries no identity value, reference or
    // path, while the authorized accessors still return them.
    let opened = open_existing_repository(&binding, fixture.deployment()).expect("open");
    assert_eq!(opened.identity().workspace_id(), record.workspace_id());
    let debug = format!("{opened:?}");
    for canary in [
        binding.repository_id(),
        binding.owner_user_id(),
        binding.owner_principal_id(),
        record.workspace_id(),
        binding.root_ref(),
        binding.database_ref(),
    ] {
        assert!(!debug.contains(canary), "the Debug output leaked a value");
    }
    assert!(!debug.contains(&root.display().to_string()));
    drop(opened);

    // Failure canary: a raw SQLite error carrying a synthetic marker keeps its
    // text through the driver, and the opening sanitizer removes it entirely.
    const CANARY: &str = "CANARY-database-text-must-not-escape";
    let raw = RepositoryError::Sqlite(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(1),
        Some(CANARY.to_owned()),
    ));
    assert!(
        format!("{raw}").contains(CANARY),
        "the control error must carry the canary"
    );
    let clean = sanitize_database_error(raw);
    assert!(matches!(&clean, RepositoryError::DatabaseUnreadable));
    assert!(!format!("{clean}").contains(CANARY));
    assert!(!format!("{clean:?}").contains(CANARY));
    assert!(std::error::Error::source(&clean).is_none());

    // A typed classification survives sanitization unchanged.
    let classified = sanitize_database_error(RepositoryError::UnsupportedSchemaVersion(99));
    assert!(matches!(
        classified,
        RepositoryError::UnsupportedSchemaVersion(99)
    ));
}

/// Counts this process's open file descriptors that refer to one path.
/// Linux exposes them through `/proc`; no observation exists elsewhere.
#[cfg(target_os = "linux")]
pub(super) fn open_descriptors(path: &Path) -> usize {
    let canonical = std::fs::canonicalize(path).expect("canonical path");
    std::fs::read_dir("/proc/self/fd")
        .expect("file descriptors")
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            std::fs::read_link(entry.path())
                .map(|target| target == canonical)
                .unwrap_or(false)
        })
        .count()
}

#[test]
fn o12_complete_lifecycle_opens_closes_and_reopens() {
    let fixture = BindingFixture::create("opening-lifecycle");
    let binding = fixture.binding();
    let (root, record) = opened_layout(&fixture, &binding);
    #[cfg(target_os = "linux")]
    let database = database_path(&root);
    let before = tree_inventory(&root);

    // One genuine authority-resolved binding goes through physical path
    // validation, the existing writer lock and its physical revalidation, the
    // read-only SQLite opening, schema classification and internal identity
    // verification, and comes back as an opaque OpenedRepository.
    let opened = open_existing_repository(&binding, fixture.deployment()).expect("first open");
    assert_eq!(opened.repository_id(), binding.repository_id());
    assert_eq!(opened.identity().workspace_id(), record.workspace_id());
    assert_eq!(
        opened.identity().owner_principal_id(),
        binding.owner_principal_id()
    );
    assert!(opened
        .identity()
        .is_bound_to_deployment(fixture.deployment_root()));

    // The value holds both the read-only connection and the writer lock.
    #[cfg(target_os = "linux")]
    assert!(open_descriptors(&database) >= 1, "the connection is open");
    assert!(matches!(
        lock_error(acquire_repository_writer_lock(
            &binding,
            fixture.deployment()
        )),
        RepositoryError::WriterBusy
    ));

    // Dropping closes the connection first, then releases the OS lock.
    drop(opened);
    #[cfg(target_os = "linux")]
    assert_eq!(open_descriptors(&database), 0, "the connection is closed");
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);

    // The same repository then reopens successfully and verifies again.
    let reopened = open_existing_repository(&binding, fixture.deployment()).expect("reopen");
    assert_eq!(reopened.repository_id(), binding.repository_id());
    assert_eq!(reopened.identity().workspace_id(), record.workspace_id());
    drop(reopened);
    assert_inventory(&root, &before);
    assert_lock_released(&fixture, &binding);
}
