//! Versioned, transactional schema migration for the accounts database.
//!
//! A step's DDL, application identifier and `user_version` advance in one
//! transaction. A failure rolls back the whole step, so no partial schema
//! and no advanced version remain.

use std::collections::BTreeSet;

use rusqlite::{params, Connection};

use crate::error::AccountsError;
use crate::schema::{
    ACCOUNTS_APPLICATION_ID, ACCOUNTS_SCHEMA_VERSION, EXPECTED_COLUMNS, EXPLICIT_INDEX_NAMES,
    SCHEMA_V1, TABLE_NAMES, TRIGGER_NAMES,
};

/// One ordered schema step.
pub(crate) struct MigrationStep {
    pub(crate) version: i64,
    pub(crate) sql: &'static str,
}

/// The accounts migration ladder. One step exists at version 1.
pub(crate) const MIGRATION_STEPS: &[MigrationStep] = &[MigrationStep {
    version: 1,
    sql: SCHEMA_V1,
}];

/// Applies every step after `from_version` in order.
pub(crate) fn apply_steps(
    connection: &mut Connection,
    from_version: i64,
    steps: &[MigrationStep],
) -> Result<i64, AccountsError> {
    let mut version = from_version;
    for step in steps.iter().filter(|step| step.version > from_version) {
        if step.version != version + 1 {
            return Err(AccountsError::InconsistentSchema(format!(
                "migration ladder gap: at version {version}, next step is {}",
                step.version
            )));
        }
        let transaction = connection.transaction()?;
        transaction.execute_batch(step.sql)?;
        transaction.pragma_update(None, "application_id", ACCOUNTS_APPLICATION_ID)?;
        transaction.pragma_update(None, "user_version", step.version)?;
        transaction.commit()?;
        version = step.version;
    }
    Ok(version)
}

/// Initializes a verified-empty database to the current schema.
pub(crate) fn initialize_schema(connection: &mut Connection) -> Result<(), AccountsError> {
    let version = read_user_version(connection)?;
    if version != 0 {
        return Err(AccountsError::UnsupportedSchemaVersion(version));
    }
    let final_version = apply_steps(connection, version, MIGRATION_STEPS)?;
    if final_version != ACCOUNTS_SCHEMA_VERSION {
        return Err(AccountsError::InconsistentSchema(format!(
            "migration finished at version {final_version}, expected {ACCOUNTS_SCHEMA_VERSION}"
        )));
    }
    Ok(())
}

/// Advances a supported existing schema to the current version.
///
/// Version 0 is refused here. Creating the first schema requires the
/// explicit initialization path.
pub(crate) fn migrate_to_current(connection: &mut Connection) -> Result<(), AccountsError> {
    let version = read_user_version(connection)?;
    if version == 0 {
        return Err(AccountsError::UninitializedDatabase);
    }
    if version > ACCOUNTS_SCHEMA_VERSION {
        return Err(AccountsError::UnsupportedSchemaVersion(version));
    }
    let final_version = apply_steps(connection, version, MIGRATION_STEPS)?;
    if final_version != ACCOUNTS_SCHEMA_VERSION {
        return Err(AccountsError::InconsistentSchema(format!(
            "migration finished at version {final_version}, expected {ACCOUNTS_SCHEMA_VERSION}"
        )));
    }
    verify_schema(connection)
}

/// Reads `PRAGMA application_id`.
pub(crate) fn read_application_id(connection: &Connection) -> Result<i32, AccountsError> {
    Ok(connection.query_row("PRAGMA application_id", [], |row| row.get(0))?)
}

/// Reads `PRAGMA user_version`.
pub(crate) fn read_user_version(connection: &Connection) -> Result<i64, AccountsError> {
    Ok(connection.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

/// Names of non-internal tables, sorted.
pub(crate) fn application_table_names(
    connection: &Connection,
) -> Result<Vec<String>, AccountsError> {
    let mut statement = connection.prepare(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut names = Vec::new();
    for row in rows {
        names.push(row?);
    }
    Ok(names)
}

fn table_columns(connection: &Connection, table: &str) -> Result<Vec<String>, AccountsError> {
    let mut statement =
        connection.prepare("SELECT name FROM pragma_table_info(?1) ORDER BY cid")?;
    let rows = statement.query_map(params![table], |row| row.get::<_, String>(0))?;
    let mut names = Vec::new();
    for row in rows {
        names.push(row?);
    }
    Ok(names)
}

fn explicit_index_names(connection: &Connection) -> Result<Vec<String>, AccountsError> {
    let mut statement = connection.prepare(
        "SELECT name FROM sqlite_master \
         WHERE type = 'index' AND name NOT LIKE 'sqlite_autoindex%' ORDER BY name",
    )?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut names = Vec::new();
    for row in rows {
        names.push(row?);
    }
    Ok(names)
}

fn trigger_names(connection: &Connection) -> Result<Vec<String>, AccountsError> {
    let mut statement = connection
        .prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' ORDER BY name")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    let mut names = Vec::new();
    for row in rows {
        names.push(row?);
    }
    Ok(names)
}

fn compare_sets(label: &str, expected: &[&str], actual: &[String]) -> Result<(), AccountsError> {
    let expected_set: BTreeSet<&str> = expected.iter().copied().collect();
    let actual_set: BTreeSet<&str> = actual.iter().map(String::as_str).collect();
    if expected_set == actual_set {
        return Ok(());
    }
    let missing: Vec<&str> = expected_set.difference(&actual_set).copied().collect();
    let unexpected: Vec<&str> = actual_set.difference(&expected_set).copied().collect();
    Err(AccountsError::InconsistentSchema(format!(
        "{label} differ: missing {missing:?}, unexpected {unexpected:?}"
    )))
}

/// Verifies that the opened database contains exactly the approved schema.
///
/// Two layers run. The first compares the approved inventory of table,
/// column, explicit index and trigger names. The second compares a canonical
/// structural description of the opened database with a trusted reference
/// created from the approved migration in an isolated in-memory database.
/// The second layer covers column types, nullability, primary keys, unique
/// constraints, foreign keys, check constraints, partial-index predicates,
/// index columns and uniqueness, trigger definitions and STRICT tables.
pub(crate) fn verify_schema(connection: &Connection) -> Result<(), AccountsError> {
    let tables = application_table_names(connection)?;
    compare_sets("application tables", &TABLE_NAMES, &tables)?;

    for (table, expected_columns) in EXPECTED_COLUMNS {
        let actual = table_columns(connection, table)?;
        let expected: Vec<String> = expected_columns
            .iter()
            .map(|name| (*name).to_owned())
            .collect();
        if actual != expected {
            return Err(AccountsError::InconsistentSchema(format!(
                "columns of {table} differ: expected {expected:?}, found {actual:?}"
            )));
        }
    }

    let indexes = explicit_index_names(connection)?;
    compare_sets("explicit indexes", &EXPLICIT_INDEX_NAMES, &indexes)?;

    let triggers = trigger_names(connection)?;
    compare_sets("triggers", &TRIGGER_NAMES, &triggers)?;

    let reference = Connection::open_in_memory()?;
    reference.execute_batch(SCHEMA_V1)?;
    let expected = describe_schema(&reference)?;
    let actual = describe_schema(connection)?;
    compare_structures(&expected, &actual)
}

/// Canonical structural facts for every object in a database.
///
/// The output is deterministic: objects are walked in name order and every
/// fact is one complete line. Comparing the sorted fact sets establishes
/// structural equivalence without parsing SQL by hand.
fn describe_schema(connection: &Connection) -> Result<Vec<String>, AccountsError> {
    let mut lines = Vec::new();

    for (object_type, name) in other_schema_objects(connection)? {
        lines.push(format!("object type={object_type} name={name}"));
    }

    for table in application_table_names(connection)? {
        let table_list_row = connection.query_row(
            "SELECT wr, strict FROM pragma_table_list \
             WHERE schema = 'main' AND name = ?1 AND type = 'table'",
            params![table],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        );
        let (without_rowid, strict) = match table_list_row {
            Ok(values) => values,
            Err(rusqlite::Error::QueryReturnedNoRows) => {
                return Err(AccountsError::InconsistentSchema(format!(
                    "table {table} is missing from pragma_table_list"
                )))
            }
            Err(error) => return Err(error.into()),
        };
        lines.push(format!(
            "table {table} without_rowid={without_rowid} strict={strict}"
        ));
        lines.push(format!(
            "table_sql {table} {}",
            table_sql(connection, &table)?
        ));

        let mut statement = connection.prepare(
            "SELECT cid, name, type, \"notnull\", dflt_value, pk, hidden \
             FROM pragma_table_xinfo(?1) ORDER BY cid",
        )?;
        let rows = statement.query_map(params![table], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })?;
        for row in rows {
            let (cid, name, column_type, notnull, default, pk, hidden) = row?;
            lines.push(format!(
                "column {table} cid={cid} name={name} type={column_type:?} \
                 notnull={notnull} default={default:?} pk={pk} hidden={hidden}"
            ));
        }

        let mut statement = connection.prepare(
            "SELECT id, seq, \"table\", \"from\", \"to\", on_update, on_delete, \"match\" \
             FROM pragma_foreign_key_list(?1) ORDER BY id, seq",
        )?;
        let rows = statement.query_map(params![table], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;
        for row in rows {
            let (id, seq, parent, from, to, on_update, on_delete, match_kind) = row?;
            lines.push(format!(
                "foreign_key {table} id={id} seq={seq} parent={parent} from={from} \
                 to={to:?} on_update={on_update} on_delete={on_delete} match={match_kind}"
            ));
        }

        let mut statement = connection.prepare(
            "SELECT seq, name, \"unique\", origin, partial \
             FROM pragma_index_list(?1) ORDER BY name",
        )?;
        let rows = statement.query_map(params![table], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })?;
        let mut indexes = Vec::new();
        for row in rows {
            indexes.push(row?);
        }
        for (seq, name, unique, origin, partial) in indexes {
            lines.push(format!(
                "index {table} seq={seq} name={name} unique={unique} \
                 origin={origin} partial={partial}"
            ));
            lines.push(format!(
                "index_sql {name} {:?}",
                index_sql(connection, &name)?
            ));
            let mut statement = connection.prepare(
                "SELECT seqno, cid, name, desc, coll, key \
                 FROM pragma_index_xinfo(?1) ORDER BY seqno",
            )?;
            let rows = statement.query_map(params![name], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            for row in rows {
                let (seqno, cid, column, desc, collation, key) = row?;
                lines.push(format!(
                    "index_column {name} seqno={seqno} cid={cid} column={column:?} \
                     desc={desc} coll={collation} key={key}"
                ));
            }
        }
    }

    let mut statement = connection.prepare(
        "SELECT name, tbl_name, sql FROM sqlite_master \
         WHERE type = 'trigger' ORDER BY name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, Option<String>>(2)?,
        ))
    })?;
    for row in rows {
        let (name, table, sql) = row?;
        lines.push(format!("trigger {name} table={table} sql={sql:?}"));
    }

    lines.sort();
    Ok(lines)
}

fn other_schema_objects(connection: &Connection) -> Result<Vec<(String, String)>, AccountsError> {
    let mut statement = connection.prepare(
        "SELECT type, name FROM sqlite_master \
         WHERE type NOT IN ('table', 'index', 'trigger') AND name NOT LIKE 'sqlite_%' \
         ORDER BY type, name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut objects = Vec::new();
    for row in rows {
        objects.push(row?);
    }
    Ok(objects)
}

fn table_sql(connection: &Connection, table: &str) -> Result<String, AccountsError> {
    Ok(connection.query_row(
        "SELECT COALESCE(sql, '') FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table],
        |row| row.get(0),
    )?)
}

fn index_sql(connection: &Connection, index: &str) -> Result<Option<String>, AccountsError> {
    use rusqlite::OptionalExtension;
    Ok(connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = ?1",
            params![index],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten())
}

fn compare_structures(expected: &[String], actual: &[String]) -> Result<(), AccountsError> {
    let expected_set: BTreeSet<&String> = expected.iter().collect();
    let actual_set: BTreeSet<&String> = actual.iter().collect();
    if expected_set == actual_set {
        return Ok(());
    }
    let missing: Vec<&String> = expected_set.difference(&actual_set).copied().collect();
    let unexpected: Vec<&String> = actual_set.difference(&expected_set).copied().collect();
    Err(AccountsError::InconsistentSchema(format!(
        "schema differs from the approved reference: {} missing fact(s) {}, {} unexpected fact(s) {}",
        missing.len(),
        bounded_facts(&missing),
        unexpected.len(),
        bounded_facts(&unexpected)
    )))
}

/// Bounds the structural diff carried in an error message.
fn bounded_facts(facts: &[&String]) -> String {
    const MAX_FACTS: usize = 4;
    const MAX_CHARS: usize = 160;
    let rendered: Vec<String> = facts
        .iter()
        .take(MAX_FACTS)
        .map(|fact| {
            if fact.chars().count() <= MAX_CHARS {
                (*fact).clone()
            } else {
                format!("{}...", fact.chars().take(MAX_CHARS).collect::<String>())
            }
        })
        .collect();
    format!("{rendered:?}")
}
