//! Isolated operational SQLite v2 foundation (MA-IMP-05A-1A).
//!
//! This module is not wired into any production opening, migration or
//! settlement path. It initializes a fresh v2 operational database only. It
//! never adopts, upgrades, resets, overwrites or repairs an existing one.
//! Only the two approved foundation tables belong to this unit.

mod access;
mod audit;
mod compatibility;
mod identity;
pub mod indexing;
mod opening;
mod paths;
pub mod personal;
pub mod projects;
mod provisioning;
mod runtime;
mod schema_v2;
mod search;
mod verification;
mod writer_lock;

pub use access::{PersonalRepositoryService, PersonalRepositoryStatus, RepositoryAccessError};
pub use opening::OpenedRepository;
pub use paths::ValidatedRepositoryPaths;
pub use runtime::RepositoryRuntimeSnapshot;
pub use verification::VerifiedRepositoryIdentity;
pub use writer_lock::RepositoryWriterLock;

#[cfg(test)]
mod access_tests;
#[cfg(test)]
mod agent_tests;
#[cfg(test)]
mod tests;

use std::fmt;

/// Typed failure of the isolated v2 foundation. It never carries secrets.
#[derive(Debug)]
pub(crate) enum RepositoryError {
    /// A repository identity field is invalid.
    InvalidIdentity(String),
    /// A timestamp is not a real normalized UTC value.
    InvalidTimestamp(String),
    /// An audit row is invalid or not allowlisted.
    InvalidAudit(String),
    /// The database already has objects and is never adopted.
    ExistingDatabase,
    /// The database was created by a different schema version.
    UnsupportedSchemaVersion(i64),
    /// No repository identity row exists.
    MissingIdentity,
    /// The persisted repository identity is structurally invalid.
    MalformedIdentity(String),
    /// The trusted binding disagrees with the operational identity.
    BindingMismatch(&'static str),
    /// The operational layout version is not supported.
    IncompatibleLayout(i64),
    /// The inspected schema is internally inconsistent.
    InvalidSchema(String),
    /// A physical repository path failed validation.
    InvalidPath(paths::PathValidationError),
    /// Another writer already holds the repository lock.
    WriterBusy,
    /// The repository writer lock could not be acquired.
    LockUnavailable,
    /// The writer lock changed between validation and acquisition.
    LockChanged,
    /// The existing repository file is not a SQLite database.
    NotADatabase,
    /// The SQLite header declares an unsupported format.
    UnsupportedDatabaseHeader,
    /// The SQLite file is shorter than its header declares.
    TruncatedDatabase,
    /// The repository database is in WAL mode and is never opened.
    WalModeRejected,
    /// WAL, SHM or journal sidecars exist beside the database.
    RecoverySidecarPresent,
    /// The read-only repository connection could not be opened.
    ConnectionUnavailable,
    /// A required read-only connection safeguard is not in effect.
    SafeguardUnavailable,
    /// The database could not be read or classified safely.
    DatabaseUnreadable,
    /// SQLite rejected the operation.
    Sqlite(rusqlite::Error),
}

impl fmt::Display for RepositoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidIdentity(reason) => write!(f, "invalid repository identity: {reason}"),
            Self::InvalidTimestamp(reason) => write!(f, "invalid timestamp: {reason}"),
            Self::InvalidAudit(reason) => write!(f, "invalid audit event: {reason}"),
            Self::ExistingDatabase => {
                f.write_str("existing database content is never adopted or overwritten")
            }
            Self::UnsupportedSchemaVersion(version) => {
                write!(f, "unsupported operational schema version: {version}")
            }
            Self::MissingIdentity => f.write_str("repository identity is missing"),
            Self::MalformedIdentity(reason) => {
                write!(f, "malformed repository identity: {reason}")
            }
            Self::BindingMismatch(field) => write!(
                f,
                "trusted repository binding does not match the operational identity: {field}"
            ),
            Self::IncompatibleLayout(version) => {
                write!(f, "incompatible repository layout version: {version}")
            }
            Self::InvalidSchema(reason) => write!(f, "invalid operational schema: {reason}"),
            Self::InvalidPath(reason) => write!(f, "invalid repository path: {reason}"),
            Self::WriterBusy => f.write_str("another writer holds the repository lock"),
            Self::LockUnavailable => {
                f.write_str("the repository writer lock could not be acquired")
            }
            Self::LockChanged => {
                f.write_str("the repository writer lock changed during acquisition")
            }
            Self::NotADatabase => {
                f.write_str("the existing repository file is not a SQLite database")
            }
            Self::UnsupportedDatabaseHeader => {
                f.write_str("the SQLite header declares an unsupported format")
            }
            Self::TruncatedDatabase => f.write_str("the SQLite file is truncated"),
            Self::WalModeRejected => {
                f.write_str("the repository database is in WAL mode and is never opened")
            }
            Self::RecoverySidecarPresent => {
                f.write_str("the repository database has WAL, SHM or journal sidecars")
            }
            Self::ConnectionUnavailable => {
                f.write_str("the repository database could not be opened read-only")
            }
            Self::SafeguardUnavailable => {
                f.write_str("a required read-only connection safeguard is not in effect")
            }
            Self::DatabaseUnreadable => {
                f.write_str("the repository database could not be read safely")
            }
            Self::Sqlite(error) => write!(f, "sqlite error: {error}"),
        }
    }
}

impl std::error::Error for RepositoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(error) => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for RepositoryError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// Shared text guard. Returns the first problem for a required identifier.
fn text_problem(value: &str) -> Option<&'static str> {
    if value.is_empty() {
        Some("must not be empty")
    } else if value.contains('\0') {
        Some("must not contain NUL")
    } else {
        None
    }
}

/// Rust-side UTC validation. Exact 20-byte shape and a real calendar value.
fn validate_utc_timestamp_rust(value: &str, field: &str) -> Result<(), RepositoryError> {
    if value.len() != 20 {
        return Err(RepositoryError::InvalidTimestamp(format!(
            "{field} must be 20 characters"
        )));
    }
    let parsed =
        chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%SZ").map_err(|_| {
            RepositoryError::InvalidTimestamp(format!("{field} is not a UTC timestamp"))
        })?;
    if parsed.format("%Y-%m-%dT%H:%M:%SZ").to_string() != value {
        return Err(RepositoryError::InvalidTimestamp(format!(
            "{field} is not canonical"
        )));
    }
    Ok(())
}

/// Strict canonical UTC timestamp shared by the identity reader and the
/// read-only schema classifier.
///
/// Exact 20-byte `YYYY-MM-DDTHH:MM:SSZ` shape, hour 00-23, minute 00-59,
/// second 00-59 and a real calendar date. The chrono validator above keeps its
/// existing behavior; this function adds the explicit clock-range rejection,
/// notably a leap second, that the calendar parser can otherwise normalize.
pub(super) fn validate_canonical_timestamp(
    value: &str,
    field: &str,
) -> Result<(), RepositoryError> {
    validate_utc_timestamp_rust(value, field)?;
    let bytes = value.as_bytes();
    let two_digits =
        |offset: usize| u32::from(bytes[offset] - b'0') * 10 + u32::from(bytes[offset + 1] - b'0');
    if two_digits(11) > 23 || two_digits(14) > 59 || two_digits(17) > 59 {
        return Err(RepositoryError::InvalidTimestamp(format!(
            "{field} has an out-of-range clock field"
        )));
    }
    Ok(())
}

/// Full UTC validation, including the SQLite `strftime` round-trip with the
/// `'+0 seconds'` modifier.
fn validate_utc_timestamp(
    conn: &rusqlite::Connection,
    value: &str,
    field: &str,
) -> Result<(), RepositoryError> {
    validate_utc_timestamp_rust(value, field)?;
    let round_trip: Option<String> = conn.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%SZ', ?1, '+0 seconds')",
        [value],
        |row| row.get(0),
    )?;
    if round_trip.as_deref() != Some(value) {
        return Err(RepositoryError::InvalidTimestamp(format!(
            "{field} fails the SQLite round-trip"
        )));
    }
    Ok(())
}
