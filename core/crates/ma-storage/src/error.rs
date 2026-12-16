use std::fmt;

use crate::settlement::FailPoint;

#[derive(Debug)]
pub enum StorageError {
    LockContention,
    Io(std::io::Error),
    InvalidId(String),
    InvalidFrontmatter(String),
    UnsupportedSchemaVersion(i64),
    HashMismatch(String),
    DuplicateId(String),
    NotFound(String),
    Validation(String),
    Sqlite(rusqlite::Error),
    SettlementConflict(String),
    ProposalConflict(String),
    Injected(FailPoint),
}

impl StorageError {
    /// Short stable kind label used by the repository scanner's problem report.
    pub fn kind(&self) -> &'static str {
        match self {
            StorageError::LockContention => "LockContention",
            StorageError::Io(_) => "Io",
            StorageError::InvalidId(_) => "InvalidId",
            StorageError::InvalidFrontmatter(_) => "InvalidFrontmatter",
            StorageError::UnsupportedSchemaVersion(_) => "UnsupportedSchemaVersion",
            StorageError::HashMismatch(_) => "HashMismatch",
            StorageError::DuplicateId(_) => "DuplicateId",
            StorageError::NotFound(_) => "NotFound",
            StorageError::Validation(_) => "Validation",
            StorageError::Sqlite(_) => "Sqlite",
            StorageError::SettlementConflict(_) => "SettlementConflict",
            StorageError::ProposalConflict(_) => "ProposalConflict",
            StorageError::Injected(_) => "Injected",
        }
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StorageError::LockContention => {
                f.write_str("writer lock contention: another process holds the writer lock")
            }
            StorageError::Io(e) => write!(f, "io error: {e}"),
            StorageError::InvalidId(id) => write!(f, "invalid identifier: {id:?}"),
            StorageError::InvalidFrontmatter(msg) => {
                write!(f, "invalid frontmatter: {msg}")
            }
            StorageError::UnsupportedSchemaVersion(v) => {
                write!(f, "unsupported schema version: {v}")
            }
            StorageError::HashMismatch(msg) => write!(f, "hash mismatch: {msg}"),
            StorageError::DuplicateId(id) => write!(f, "duplicate memory id: {id}"),
            StorageError::NotFound(what) => write!(f, "not found: {what}"),
            StorageError::Validation(msg) => write!(f, "validation failed: {msg}"),
            StorageError::Sqlite(e) => write!(f, "sqlite error: {e}"),
            StorageError::SettlementConflict(msg) => {
                write!(f, "settlement conflict: {msg}")
            }
            StorageError::ProposalConflict(msg) => {
                write!(f, "proposal conflict: {msg}")
            }
            StorageError::Injected(fp) => write!(f, "injected failure at {fp:?}"),
        }
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            StorageError::Io(e) => Some(e),
            StorageError::Sqlite(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for StorageError {
    fn from(e: std::io::Error) -> Self {
        StorageError::Io(e)
    }
}

impl From<rusqlite::Error> for StorageError {
    fn from(e: rusqlite::Error) -> Self {
        StorageError::Sqlite(e)
    }
}

impl From<serde_json::Error> for StorageError {
    fn from(e: serde_json::Error) -> Self {
        StorageError::InvalidFrontmatter(e.to_string())
    }
}
