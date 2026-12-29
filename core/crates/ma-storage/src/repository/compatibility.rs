//! Read-only schema classification (MA-IMP-05A-1C, corrected by 1C-R1).
//!
//! Classification reads only `PRAGMA user_version` and SQLite schema
//! metadata. It never creates, alters, drops, migrates, repairs or initializes
//! a database, and it never changes the journal mode or `user_version`. A
//! version number alone is never trusted: the candidate structure must match a
//! trusted baseline exactly.
//!
//! The baselines are derived from the trusted DDL itself, never from a second
//! hand-maintained description. `operational::SCHEMA_V1` and
//! `schema_v2::schema_sql()` are each executed in a private in-memory
//! reference database, and the candidate is compared against that reference
//! through SQLite's own metadata. Candidate SQL is never executed as DDL and
//! the candidate connection is only ever read.
//!
//! The comparison is conservative. Tables, columns, declared types,
//! nullability, defaults, primary-key positions, uniqueness, foreign keys,
//! STRICT and WITHOUT ROWID properties, index ownership, keys, ordering,
//! collations and partial predicates, complete trigger definitions and every
//! stored CHECK constraint must match. Any difference, and any text that
//! cannot be compared reliably, makes the candidate `Invalid`.

use rusqlite::types::Value;
use rusqlite::Connection;

use super::identity::read_repository_identity;
use super::schema_v2::schema_sql;
use super::RepositoryError;
use crate::operational::SCHEMA_V1;

/// How an inspected operational database relates to the supported schemas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchemaCompatibility {
    /// The exact legacy v1 baseline.
    LegacyV1,
    /// The exact v2 foundation schema with one valid identity row.
    FoundationV2,
    /// A schema version this build does not know. Never adopted.
    Unsupported(i64),
    /// Version zero. Never treated as fresh or safe to initialize.
    Unrecognized,
    /// A known version whose structure does not match its baseline.
    Invalid,
}

/// Classifies one database without mutating it.
pub(crate) fn classify_schema(conn: &Connection) -> Result<SchemaCompatibility, RepositoryError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    match version {
        0 => Ok(SchemaCompatibility::Unrecognized),
        1 => classify_legacy(conn),
        2 => classify_foundation(conn),
        other => Ok(SchemaCompatibility::Unsupported(other)),
    }
}

/// The exact legacy baseline, compared against the trusted `SCHEMA_V1` DDL.
fn classify_legacy(conn: &Connection) -> Result<SchemaCompatibility, RepositoryError> {
    let reference = legacy_reference()?;
    if schemas_match(conn, &reference)? {
        Ok(SchemaCompatibility::LegacyV1)
    } else {
        Ok(SchemaCompatibility::Invalid)
    }
}

/// The exact v2 foundation, compared against the trusted v2 DDL, plus one
/// fully valid singleton identity row.
fn classify_foundation(conn: &Connection) -> Result<SchemaCompatibility, RepositoryError> {
    let reference = foundation_reference()?;
    // Select only complete trusted baselines. Partial extensions and extra
    // objects still fail the full structural comparison below.
    if conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='approval_views')",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        for sql in ma_identity::approval_store::evidence_ddl() {
            reference.execute_batch(&sql)?;
        }
        if conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='personal_revisions')",
            [],
            |r| r.get::<_, bool>(0),
        )? {
            reference.execute_batch(super::personal::SCHEMA)?;
        }
    }
    if !schemas_match(conn, &reference)? {
        return Ok(SchemaCompatibility::Invalid);
    }
    // Exactly one fully valid identity row. Any read failure is an invalid
    // foundation, never an adopted database.
    if read_repository_identity(conn).is_err() {
        return Ok(SchemaCompatibility::Invalid);
    }
    Ok(SchemaCompatibility::FoundationV2)
}

/// Builds the trusted legacy reference in a private in-memory database.
///
/// Only this crate's own DDL constant is executed, never candidate SQL. The
/// reference is discarded after one classification.
fn legacy_reference() -> Result<Connection, RepositoryError> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA_V1)?;
    Ok(conn)
}

/// Builds the trusted v2 reference in a private in-memory database.
fn foundation_reference() -> Result<Connection, RepositoryError> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(&schema_sql())?;
    Ok(conn)
}

/// Compares one candidate against a trusted reference without executing any
/// candidate SQL.
fn schemas_match(candidate: &Connection, reference: &Connection) -> Result<bool, RepositoryError> {
    if table_list(candidate)? != table_list(reference)? {
        return Ok(false);
    }
    let candidate_objects = schema_objects(candidate)?;
    let reference_objects = schema_objects(reference)?;
    if candidate_objects.len() != reference_objects.len() {
        return Ok(false);
    }
    for (candidate_object, reference_object) in candidate_objects.iter().zip(&reference_objects) {
        if candidate_object.0 != reference_object.0
            || candidate_object.1 != reference_object.1
            || candidate_object.2 != reference_object.2
        {
            return Ok(false);
        }
        match (&candidate_object.3, &reference_object.3) {
            (Some(candidate_sql), Some(reference_sql)) => {
                if !sql_tokens_match(candidate_sql, reference_sql)? {
                    return Ok(false);
                }
            }
            // An object with no stored SQL is an internal object. Application
            // objects must carry a definition on both sides.
            (None, None) => {}
            _ => return Ok(false),
        }
    }
    for (kind, table, _, _) in &reference_objects {
        if kind == "table" && !table_metadata_matches(candidate, reference, table)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Compares the full column, index and foreign-key metadata of one table.
fn table_metadata_matches(
    candidate: &Connection,
    reference: &Connection,
    table: &str,
) -> Result<bool, RepositoryError> {
    for query in [TABLE_XINFO, FOREIGN_KEY_LIST] {
        if metadata_rows(candidate, query, table)? != metadata_rows(reference, query, table)? {
            return Ok(false);
        }
    }
    let indexes = index_list(reference, table)?;
    if index_list(candidate, table)? != indexes {
        return Ok(false);
    }
    // Index names come from the trusted reference, and the lists matched.
    for (index, _, _, _) in &indexes {
        if metadata_rows(candidate, INDEX_XINFO, index)?
            != metadata_rows(reference, INDEX_XINFO, index)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

const TABLE_XINFO: &str =
    "SELECT cid, name, type, \"notnull\", dflt_value, pk, hidden FROM pragma_table_xinfo(?1)";

const INDEX_XINFO: &str =
    "SELECT seqno, cid, name, \"desc\", coll, \"key\" FROM pragma_index_xinfo(?1)";

const FOREIGN_KEY_LIST: &str = "SELECT id, seq, \"table\", \"from\", \"to\", on_update, \
     on_delete, \"match\" FROM pragma_foreign_key_list(?1)";

/// One row of dynamic metadata, keeping each column's SQLite value and type.
fn metadata_rows(
    conn: &Connection,
    query: &str,
    object: &str,
) -> Result<Vec<Vec<Value>>, RepositoryError> {
    let mut statement = conn.prepare(query)?;
    let column_count = statement.column_count();
    let mut rows = statement.query([object])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        let mut values = Vec::with_capacity(column_count);
        for index in 0..column_count {
            values.push(row.get::<_, Value>(index)?);
        }
        result.push(values);
    }
    Ok(result)
}

/// One `pragma_table_list` row: name, kind, column count, WITHOUT ROWID,
/// STRICT.
type TableListRow = (String, String, i64, i64, i64);

/// Table, view and virtual-table properties: kind, column count, WITHOUT
/// ROWID and STRICT.
///
/// Internal `sqlite_*` objects are SQLite's own bookkeeping, not application
/// objects. Autoindexes are still compared through each table's index list
/// because they encode that table's constraints.
fn table_list(conn: &Connection) -> Result<Vec<TableListRow>, RepositoryError> {
    let mut statement = conn.prepare(
        "SELECT name, type, ncol, wr, strict FROM pragma_table_list \
         WHERE schema = 'main' AND name NOT GLOB 'sqlite_*' ORDER BY name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    let mut result = Vec::new();
    for row in rows {
        let entry: TableListRow = row?;
        if !is_optional_overlay(&entry.0) {
            result.push(entry);
        }
    }
    Ok(result)
}

/// The MVP-02 keyword index is a derived, disposable overlay with its own
/// use-time validation. It is not part of the trusted foundation baseline, so
/// its presence, absence or damage never changes schema classification.
fn is_optional_overlay(name: &str) -> bool {
    // MVP-03B: the durable indexing ledger follows the same disposable,
    // classifier-invisible overlay pattern as the FTS5 index.
    name == "search_meta"
        || name == "search_documents"
        || name.starts_with("search_fts")
        || name == "personal_index_control"
        || name == "personal_index_jobs"
        || name == "personal_index_audit"
        || name == "personal_index_jobs_claim"
        // MA-MVP-C: durable agent proposal drafts are a disposable overlay
        // with use-time owner-binding validation, like the indexes above.
        || name == "agent_proposals"
        // MA-DAILY-05: optional project registry and explicit workspace mappings.
        || name == "projects"
        || name == "project_workspace_mappings"
        || name == "idx_project_workspace_mappings_project"
}

/// Index name, uniqueness, origin (primary key, unique constraint or created)
/// and partiality for one table, ordered by name.
fn index_list(
    conn: &Connection,
    table: &str,
) -> Result<Vec<(String, i64, String, i64)>, RepositoryError> {
    let mut statement = conn.prepare(
        "SELECT name, \"unique\", origin, partial FROM pragma_index_list(?1) ORDER BY name",
    )?;
    let rows = statement.query_map([table], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })?;
    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
}

/// One application object from `sqlite_master`: kind, name, owning or target
/// table, and stored SQL.
type SchemaObject = (String, String, String, Option<String>);

/// Application objects of every kind in name order.
///
/// GLOB, not LIKE: an underscore is a wildcard in LIKE but literal in GLOB.
fn schema_objects(conn: &Connection) -> Result<Vec<SchemaObject>, RepositoryError> {
    let mut statement = conn.prepare(
        "SELECT type, name, tbl_name, sql FROM sqlite_master \
         WHERE name NOT GLOB 'sqlite_*' ORDER BY type, name",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
    })?;
    let mut result = Vec::new();
    for row in rows {
        let entry: SchemaObject = row?;
        if !is_optional_overlay(&entry.1) {
            result.push(entry);
        }
    }
    Ok(result)
}

/// Compares two stored SQL definitions by token sequence.
///
/// Whitespace and comments carry no meaning and are skipped. Bare words are
/// compared case-insensitively, which is how SQLite resolves keywords,
/// identifiers and function names. String literals, quoted identifiers,
/// numbers and operators are compared byte for byte, so a change inside a
/// literal or a quoted name is never hidden. Candidate text that cannot be
/// tokenized is a mismatch, so unknown structures fail closed. A trusted
/// reference that cannot be tokenized is an internal inconsistency.
fn sql_tokens_match(candidate: &str, reference: &str) -> Result<bool, RepositoryError> {
    let Some(reference) = sql_tokens(reference) else {
        return Err(RepositoryError::InvalidSchema(
            "trusted reference SQL is not tokenizable".to_owned(),
        ));
    };
    Ok(match sql_tokens(candidate) {
        Some(candidate) => candidate == reference,
        None => false,
    })
}

/// Splits one SQL definition into comparable tokens, or `None` when the text
/// is malformed, for example an unterminated literal or comment.
fn sql_tokens(sql: &str) -> Option<Vec<String>> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte.is_ascii_whitespace() {
            index += 1;
        } else if byte == b'-' && bytes.get(index + 1) == Some(&b'-') {
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
        } else if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            loop {
                if index + 1 >= bytes.len() {
                    return None;
                }
                if bytes[index] == b'*' && bytes[index + 1] == b'/' {
                    index += 2;
                    break;
                }
                index += 1;
            }
        } else if byte == b'\'' {
            let start = index;
            index += 1;
            loop {
                if index >= bytes.len() {
                    return None;
                }
                if bytes[index] == b'\'' {
                    if bytes.get(index + 1) == Some(&b'\'') {
                        index += 2;
                        continue;
                    }
                    index += 1;
                    break;
                }
                index += 1;
            }
            tokens.push(sql[start..index].to_owned());
        } else if byte == b'"' || byte == b'`' || byte == b'[' {
            let close = if byte == b'[' { b']' } else { byte };
            let start = index;
            index += 1;
            loop {
                if index >= bytes.len() {
                    return None;
                }
                if bytes[index] == close {
                    if close != b']' && bytes.get(index + 1) == Some(&close) {
                        index += 2;
                        continue;
                    }
                    index += 1;
                    break;
                }
                index += 1;
            }
            tokens.push(sql[start..index].to_owned());
        } else if byte.is_ascii_digit()
            || (byte == b'.' && bytes.get(index + 1).is_some_and(u8::is_ascii_digit))
        {
            let start = index;
            index += 1;
            while index < bytes.len() {
                let next = bytes[index];
                let continues = next.is_ascii_alphanumeric()
                    || next == b'.'
                    || next == b'_'
                    || ((next == b'+' || next == b'-') && matches!(bytes[index - 1], b'e' | b'E'));
                if continues {
                    index += 1;
                } else {
                    break;
                }
            }
            tokens.push(sql[start..index].to_owned());
        } else if byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80 {
            let start = index;
            while index < bytes.len() {
                let next = bytes[index];
                if next.is_ascii_alphanumeric() || next == b'_' || next == b'$' || next >= 0x80 {
                    index += 1;
                } else {
                    break;
                }
            }
            tokens.push(sql[start..index].to_ascii_lowercase());
        } else {
            // Operators and punctuation: one byte each, compared exactly.
            tokens.push((byte as char).to_string());
            index += 1;
        }
    }
    Some(tokens)
}
