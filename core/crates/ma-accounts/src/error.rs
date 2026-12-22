//! Typed errors for the accounts storage foundation.
//!
//! Messages never carry credential material, token values or database
//! contents. Constraint messages come from SQLite and name schema objects
//! only.

use std::path::PathBuf;

/// Failure of an accounts storage operation.
#[derive(Debug)]
pub enum AccountsError {
    /// A filesystem operation failed.
    Io(std::io::Error),
    /// SQLite failed an operation for a reason other than a constraint.
    Sqlite(rusqlite::Error),
    /// SQLite rejected the operation through a CHECK, UNIQUE, FOREIGN KEY,
    /// NOT NULL or trigger constraint.
    ConstraintViolation(String),
    /// A JSON value could not be produced or parsed.
    Json(serde_json::Error),
    /// Initialization was requested where an accounts database already exists.
    AlreadyExists(PathBuf),
    /// An existing accounts database was expected but is absent.
    NotFound(PathBuf),
    /// The file carries a different SQLite application identifier.
    WrongApplicationId { expected: i32, found: i32 },
    /// The schema version is not supported by this build.
    UnsupportedSchemaVersion(i64),
    /// The file has the accounts identity but no initialized schema.
    UninitializedDatabase,
    /// The identity and version match but the schema is incomplete or different.
    InconsistentSchema(String),
    /// The database contains foreign key violations.
    ForeignKeyViolations(Vec<String>),
    /// Another process holds the accounts writer lock.
    LockContention,
    /// A caller supplied an invalid value.
    InvalidInput(String),
    /// More than one account normalizes to the same email identifier.
    EmailCollision,
    /// First-account bootstrap was already completed or the deployment is
    /// not empty.
    BootstrapAlreadyCompleted,
    /// The expected credential changed before a conditional mutation.
    CredentialChanged,
    /// The owning account is disabled or otherwise unavailable.
    AccountUnavailable,
    /// The presented session credential is unknown, expired, revoked or
    /// otherwise not usable. Deliberately undifferentiated.
    SessionUnavailable,
    /// A mandatory audit insert failed and the protected mutation rolled
    /// back.
    AuditFailure,
    /// Credentials are wrong, unknown, disabled, revoked or malformed.
    AuthenticationFailed,
    /// An authentication attempt is rate limited.
    RateLimited {
        /// Seconds until the applicable window permits another attempt.
        retry_after_seconds: u64,
    },
    /// A session names organization or team context that this deployment
    /// cannot verify.
    UnsupportedActiveContext,
}

impl std::fmt::Display for AccountsError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "filesystem error: {error}"),
            Self::Sqlite(error) => write!(formatter, "sqlite error: {error}"),
            Self::ConstraintViolation(message) => {
                write!(formatter, "database constraint rejected the operation: {message}")
            }
            Self::Json(error) => write!(formatter, "json error: {error}"),
            Self::AlreadyExists(path) => write!(
                formatter,
                "accounts database already exists at {}; initialization is refused",
                path.display()
            ),
            Self::NotFound(path) => {
                write!(formatter, "accounts database not found at {}", path.display())
            }
            Self::WrongApplicationId { expected, found } => write!(
                formatter,
                "not a Memory Atlas accounts database: application_id {found} does not match {expected}"
            ),
            Self::UnsupportedSchemaVersion(version) => write!(
                formatter,
                "unsupported accounts schema version {version}"
            ),
            Self::UninitializedDatabase => write!(
                formatter,
                "accounts database is not initialized; run explicit initialization"
            ),
            Self::InconsistentSchema(detail) => {
                write!(formatter, "accounts schema is inconsistent: {detail}")
            }
            Self::ForeignKeyViolations(rows) => write!(
                formatter,
                "accounts database has {} foreign key violation(s): {}",
                rows.len(),
                rows.join(", ")
            ),
            Self::LockContention => write!(
                formatter,
                "another process owns the accounts writer lock"
            ),
            Self::InvalidInput(message) => write!(formatter, "invalid input: {message}"),
            Self::EmailCollision => formatter.write_str(
                "more than one account normalizes to the same email identifier",
            ),
            Self::BootstrapAlreadyCompleted => formatter
                .write_str("first-account bootstrap is not permitted; the deployment is not empty"),
            Self::CredentialChanged => {
                formatter.write_str("the password credential changed during the operation")
            }
            Self::AccountUnavailable => {
                formatter.write_str("the owning account is unavailable")
            }
            Self::SessionUnavailable => {
                formatter.write_str("the session credential is not usable")
            }
            Self::AuditFailure => {
                formatter.write_str("mandatory audit persistence failed; the mutation rolled back")
            }
            Self::AuthenticationFailed => formatter.write_str("authentication failed"),
            Self::RateLimited {
                retry_after_seconds,
            } => write!(
                formatter,
                "authentication is rate limited; retry after {retry_after_seconds} seconds"
            ),
            Self::UnsupportedActiveContext => {
                formatter.write_str("active organization or team context is not supported")
            }
        }
    }
}

impl std::error::Error for AccountsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::Sqlite(error) => Some(error),
            Self::Json(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for AccountsError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for AccountsError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<rusqlite::Error> for AccountsError {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::SqliteFailure(code, Some(message))
                if code.code == rusqlite::ErrorCode::ConstraintViolation =>
            {
                Self::ConstraintViolation(message)
            }
            other => Self::Sqlite(other),
        }
    }
}
