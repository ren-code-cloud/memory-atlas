use rusqlite::{params, Connection};

use super::{
    text_problem, validate_canonical_timestamp, validate_utc_timestamp_rust, RepositoryError,
};

/// The single repository identity row of one personal repository.
///
/// Internal to `ma-storage`. It is constructed only through [`Self::new`],
/// which enforces the canonical identity contract. It is not a public type and
/// cannot be built from caller-controlled SQL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepositoryIdentityRecord {
    repository_id: String,
    workspace_id: String,
    owner_id: String,
    created_at: String,
}

impl RepositoryIdentityRecord {
    /// Validates and builds one identity record.
    ///
    /// `repository_id` and `workspace_id` must be distinct canonical lowercase
    /// UUIDv7 values and `created_at` a normalized UTC timestamp.
    pub(crate) fn new(
        repository_id: &str,
        workspace_id: &str,
        owner_id: &str,
        created_at: &str,
    ) -> Result<Self, RepositoryError> {
        validate_canonical_uuid7(repository_id, "repository_id")?;
        validate_canonical_uuid7(workspace_id, "workspace_id")?;
        if repository_id == workspace_id {
            return Err(RepositoryError::InvalidIdentity(
                "repository_id and workspace_id must be distinct".to_owned(),
            ));
        }
        if let Some(problem) = text_problem(owner_id) {
            return Err(RepositoryError::InvalidIdentity(format!(
                "owner_id {problem}"
            )));
        }
        validate_utc_timestamp_rust(created_at, "created_at")?;
        Ok(Self {
            repository_id: repository_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            owner_id: owner_id.to_owned(),
            created_at: created_at.to_owned(),
        })
    }

    pub(crate) fn repository_id(&self) -> &str {
        &self.repository_id
    }

    pub(crate) fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub(crate) fn owner_id(&self) -> &str {
        &self.owner_id
    }

    pub(crate) fn created_at(&self) -> &str {
        &self.created_at
    }

    /// Approved v2 invariant: the only supported repository kind.
    ///
    /// The persisted value is validated against it by
    /// [`read_repository_identity`]; it is never repaired or defaulted.
    pub(crate) fn repository_kind(&self) -> &'static str {
        "user"
    }

    /// Approved v2 invariant: the only supported operational layout.
    ///
    /// The persisted value is validated against it by
    /// [`read_repository_identity`]; it is never repaired or defaulted.
    pub(crate) fn layout_version(&self) -> i64 {
        2
    }

    fn root_ref(&self) -> String {
        format!("repositories/{}", self.repository_id)
    }

    fn database_ref(&self) -> String {
        format!("{}/.state/repository.sqlite3", self.root_ref())
    }

    /// Inserts the derived identity row. The caller owns the transaction.
    pub(super) fn insert(&self, conn: &Connection) -> Result<(), RepositoryError> {
        conn.execute(
            "INSERT INTO repository_identity(
                 singleton_id, repository_id, workspace_id, repository_kind,
                 owner_id, root_ref, database_ref, layout_version, created_at
             ) VALUES (1, ?1, ?2, 'user', ?3, ?4, ?5, 2, ?6)",
            params![
                self.repository_id,
                self.workspace_id,
                self.owner_id,
                self.root_ref(),
                self.database_ref(),
                self.created_at,
            ],
        )?;
        Ok(())
    }
}

/// Reads and validates the singleton v2 repository identity row.
///
/// Every persisted value is validated independently of the SQL CHECK
/// constraints and of any caller-supplied record. Nothing is repaired,
/// normalized or fabricated: an unexpected row is a typed fail-closed error.
pub(super) fn read_repository_identity(
    conn: &Connection,
) -> Result<RepositoryIdentityRecord, RepositoryError> {
    let mut statement = conn.prepare(
        "SELECT singleton_id, repository_id, workspace_id, repository_kind, owner_id, \
                root_ref, database_ref, layout_version, created_at \
         FROM repository_identity ORDER BY singleton_id",
    )?;
    let mut rows = statement.query([])?;
    let Some(row) = rows.next()? else {
        return Err(RepositoryError::MissingIdentity);
    };
    let singleton_id: i64 = row.get(0)?;
    let repository_id: String = row.get(1)?;
    let workspace_id: String = row.get(2)?;
    let repository_kind: String = row.get(3)?;
    let owner_id: String = row.get(4)?;
    let root_ref: String = row.get(5)?;
    let database_ref: String = row.get(6)?;
    let layout_version: i64 = row.get(7)?;
    let created_at: String = row.get(8)?;
    if rows.next()?.is_some() {
        return Err(RepositoryError::MalformedIdentity(
            "more than one identity row".to_owned(),
        ));
    }
    if singleton_id != 1 {
        return Err(RepositoryError::MalformedIdentity(
            "singleton_id must be 1".to_owned(),
        ));
    }
    // The shared constructor enforces the UUIDv7 shape, distinct repository
    // and workspace ids, the nonempty NUL-free owner and the timestamp shape.
    let record =
        RepositoryIdentityRecord::new(&repository_id, &workspace_id, &owner_id, &created_at)?;
    validate_canonical_timestamp(&created_at, "created_at")?;
    if repository_kind != record.repository_kind() {
        return Err(RepositoryError::MalformedIdentity(
            "repository_kind must be 'user'".to_owned(),
        ));
    }
    if layout_version != record.layout_version() {
        return Err(RepositoryError::IncompatibleLayout(layout_version));
    }
    let expected_root = format!("repositories/{repository_id}");
    if root_ref != expected_root {
        return Err(RepositoryError::MalformedIdentity(
            "root_ref must derive from repository_id".to_owned(),
        ));
    }
    let expected_database = format!("{expected_root}/.state/repository.sqlite3");
    if database_ref != expected_database {
        return Err(RepositoryError::MalformedIdentity(
            "database_ref must derive from root_ref".to_owned(),
        ));
    }
    Ok(record)
}

/// Canonical lowercase UUIDv7 with the RFC 9562 version and variant bits.
fn validate_canonical_uuid7(value: &str, field: &str) -> Result<(), RepositoryError> {
    let invalid = |reason: &str| RepositoryError::InvalidIdentity(format!("{field} {reason}"));
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return Err(invalid("must be 36 characters"));
    }
    for (index, byte) in bytes.iter().enumerate() {
        match index {
            8 | 13 | 18 | 23 => {
                if *byte != b'-' {
                    return Err(invalid("has a misplaced separator"));
                }
            }
            _ => {
                if !(byte.is_ascii_digit() || (b'a'..=b'f').contains(byte)) {
                    return Err(invalid("must be lowercase hexadecimal"));
                }
            }
        }
    }
    if bytes[14] != b'7' {
        return Err(invalid("must be a version 7 UUID"));
    }
    if !matches!(bytes[19], b'8' | b'9' | b'a' | b'b') {
        return Err(invalid("must have an RFC 9562 variant"));
    }
    Ok(())
}
