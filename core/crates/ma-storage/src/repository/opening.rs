//! Trusted existing-only SQLite repository opening (MA-IMP-05A-2B-2).
//!
//! One already-validated personal repository database is opened read-only
//! while the accepted writer lock is held. Nothing is created, adopted,
//! migrated or recovered. A missing, invalid or truncated file, a WAL
//! database, recovery sidecars, a non-foundation schema and any identity
//! mismatch are rejected, and the connection is always closed before the lock
//! is released.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use ma_identity::{DeploymentRoot, VerifiedRepositoryBinding};
use rusqlite::{Connection, OpenFlags};

use super::compatibility::{classify_schema, SchemaCompatibility};
use super::identity::read_repository_identity;
use super::paths::{Expected, PhysicalIdentity};
use super::verification::{verify_repository_identity, VerifiedRepositoryIdentity};
use super::writer_lock::{acquire_repository_writer_lock, RepositoryWriterLock};
use super::RepositoryError;

/// The fixed SQLite header prefix.
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";
/// The minimum complete SQLite header.
const HEADER_BYTES: usize = 100;
/// Sidecars that imply unresolved write state. They are never touched.
const SIDECARS: [&str; 3] = ["-wal", "-shm", "-journal"];
/// The bounded busy timeout in milliseconds.
const BUSY_TIMEOUT_MS: i64 = 1000;

/// One opened, verified personal repository.
///
/// Owns the read-only connection, the consistency-proven identity and the
/// writer lock for the lifetime of the value. Private fields and constructor,
/// no `Clone`, `Default`, `From`, `Serialize` or `Deserialize`, and no accessor
/// for the connection or the held lock. Dropping it closes the connection and
/// then releases the OS lock.
pub struct OpenedRepository {
    /// Declared first. Rust drops fields in declaration order, so the
    /// connection closes before the writer lock is released.
    connection: Connection,
    identity: VerifiedRepositoryIdentity,
    /// Held for the lifetime of the value; only ever dropped.
    pub(super) _lock: RepositoryWriterLock,
}

impl OpenedRepository {
    fn new(
        connection: Connection,
        identity: VerifiedRepositoryIdentity,
        lock: RepositoryWriterLock,
    ) -> Self {
        Self {
            connection,
            identity,
            _lock: lock,
        }
    }

    pub fn identity(&self) -> &VerifiedRepositoryIdentity {
        &self.identity
    }

    pub fn repository_id(&self) -> &str {
        self.identity.repository_id()
    }

    /// Test-only borrow of the read-only connection. It cannot take ownership,
    /// and it does not exist in production builds.
    #[cfg(test)]
    pub(super) fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Re-read the entire foundation and compare the workspace, which is
    /// absent from the registry binding but fixed for this generation.
    pub(super) fn inspect_reused(
        &mut self,
        binding: &VerifiedRepositoryBinding,
        deployment: &DeploymentRoot,
    ) -> Result<(), RepositoryError> {
        self.revalidate_physical_association(binding, deployment)?;
        let current = verify_within_read_transaction(&mut self.connection, binding, deployment)?;
        if current.workspace_id() != self.identity.workspace_id() {
            return Err(RepositoryError::InvalidIdentity(
                "repository workspace changed".into(),
            ));
        }
        self.revalidate_physical_association(binding, deployment)
    }

    /// Narrow physical-association revalidation for sibling runtime modules.
    ///
    /// It forwards to the retained evidence on the held writer lock and
    /// exposes no snapshot or handle.
    pub(super) fn revalidate_physical_association(
        &self,
        binding: &VerifiedRepositoryBinding,
        deployment: &DeploymentRoot,
    ) -> Result<(), RepositoryError> {
        self._lock
            .revalidate_physical_association(binding, deployment)
    }
}

impl std::fmt::Debug for OpenedRepository {
    /// Diagnostics never disclose paths, identifiers, references, file
    /// handles or database contents.
    ///
    /// The identity is redacted as a whole rather than through its own Debug,
    /// which is an accepted API and stays unchanged. Its explicit accessors,
    /// [`Self::identity`] and [`Self::repository_id`], remain the only way to
    /// read the values.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OpenedRepository")
            .field("identity", &"<verified>")
            .field("connection", &"<read-only>")
            .field("lock", &"<held>")
            .finish()
    }
}

/// Opens the existing database of one bound repository.
///
/// The only inputs are the trusted binding and the deployment root. Every path
/// is derived internally by the accepted path validator and the accepted
/// writer lock, so no caller can select a repository path or identity.
pub(crate) fn open_existing_repository(
    binding: &VerifiedRepositoryBinding,
    deployment: &DeploymentRoot,
) -> Result<OpenedRepository, RepositoryError> {
    open_inner(binding, deployment, &mut |_| {})
}

/// Test-only entry point. The hook runs after the pre-open inspection and
/// before SQLite is opened; it cannot skip a check. It does not exist in
/// production builds.
#[cfg(test)]
pub(super) fn open_with_hook(
    binding: &VerifiedRepositoryBinding,
    deployment: &DeploymentRoot,
    hook: &mut dyn FnMut(&Path),
) -> Result<OpenedRepository, RepositoryError> {
    open_inner(binding, deployment, hook)
}

fn open_inner(
    binding: &VerifiedRepositoryBinding,
    deployment: &DeploymentRoot,
    hook: &mut dyn FnMut(&Path),
) -> Result<OpenedRepository, RepositoryError> {
    // The accepted writer lock is acquired first. It derives every path
    // internally and revalidates the physical repository, so no database
    // access can happen without it.
    let lock = acquire_repository_writer_lock(binding, deployment)?;
    let database = lock.database();

    // The database identity is captured around the open, so a detectable
    // replacement during opening is rejected.
    let before = PhysicalIdentity::capture(database, Expected::RegularFile)?;
    inspect_database_file(database, before)?;
    hook(database);
    let connection = open_read_only(database)?;
    if PhysicalIdentity::capture(database, Expected::RegularFile)? != before {
        return Err(RepositoryError::LockChanged);
    }

    configure_safeguards(&connection)?;

    let mut connection = connection;
    let identity = verify_within_read_transaction(&mut connection, binding, deployment)?;
    Ok(OpenedRepository::new(connection, identity, lock))
}

/// Validates the existing database file before SQLite opens it.
///
/// The opened handle must be the identity captured from the path, so a
/// detectable swap between the checks is rejected. Sidecars are only inspected:
/// they are never opened, deleted, moved or repaired.
fn inspect_database_file(
    database: &Path,
    expected: PhysicalIdentity,
) -> Result<(), RepositoryError> {
    for suffix in SIDECARS {
        match std::fs::symlink_metadata(sidecar(database, suffix)) {
            Ok(_) => return Err(RepositoryError::RecoverySidecarPresent),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(RepositoryError::ConnectionUnavailable),
        }
    }
    let mut file = File::open(database).map_err(|_| RepositoryError::ConnectionUnavailable)?;
    let metadata = file
        .metadata()
        .map_err(|_| RepositoryError::ConnectionUnavailable)?;
    if !metadata.is_file() {
        return Err(RepositoryError::NotADatabase);
    }
    if PhysicalIdentity::from_metadata(&metadata) != expected {
        return Err(RepositoryError::LockChanged);
    }
    let length = metadata.len();
    if length < SQLITE_MAGIC.len() as u64 {
        return Err(RepositoryError::NotADatabase);
    }
    let mut header = [0u8; HEADER_BYTES];
    file.read_exact(&mut header[..SQLITE_MAGIC.len()])
        .map_err(|_| RepositoryError::NotADatabase)?;
    if &header[..SQLITE_MAGIC.len()] != SQLITE_MAGIC {
        return Err(RepositoryError::NotADatabase);
    }
    // The magic matched, so a short file is a truncated database.
    if length < HEADER_BYTES as u64 {
        return Err(RepositoryError::TruncatedDatabase);
    }
    file.read_exact(&mut header[SQLITE_MAGIC.len()..])
        .map_err(|_| RepositoryError::TruncatedDatabase)?;
    let page_size = match u16::from_be_bytes([header[16], header[17]]) {
        1 => 65536usize,
        value if value >= 512 && value.is_power_of_two() => usize::from(value),
        _ => return Err(RepositoryError::NotADatabase),
    };
    let (write_version, read_version) = (header[18], header[19]);
    if write_version == 2 || read_version == 2 {
        return Err(RepositoryError::WalModeRejected);
    }
    if write_version != 1 || read_version != 1 {
        return Err(RepositoryError::UnsupportedDatabaseHeader);
    }
    let schema_format = u32::from_be_bytes([header[44], header[45], header[46], header[47]]);
    if !(1..=4).contains(&schema_format) {
        return Err(RepositoryError::UnsupportedDatabaseHeader);
    }
    if length % page_size as u64 != 0 {
        return Err(RepositoryError::TruncatedDatabase);
    }
    let page_count = u32::from_be_bytes([header[28], header[29], header[30], header[31]]);
    if page_count != 0 && length < u64::from(page_count) * page_size as u64 {
        return Err(RepositoryError::TruncatedDatabase);
    }
    Ok(())
}

/// One sidecar path beside the database. It is never opened.
fn sidecar(database: &Path, suffix: &str) -> PathBuf {
    let mut name = database.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Opens the existing database read-only.
///
/// No `CREATE`, no URI interpretation, no extension loading and no following a
/// final symbolic link where the platform supports it. Errors are mapped to a
/// redacted type because the driver message can contain the path.
fn open_read_only(database: &Path) -> Result<Connection, RepositoryError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    Connection::open_with_flags(database, flags).map_err(|_| RepositoryError::ConnectionUnavailable)
}

/// Sets and then verifies the connection-local safeguards.
///
/// Every setting is connection state, never a persistent database change. The
/// journal mode is only queried, never assigned.
fn configure_safeguards(connection: &Connection) -> Result<(), RepositoryError> {
    connection
        .execute_batch(
            "PRAGMA query_only=ON; \
             PRAGMA foreign_keys=ON; \
             PRAGMA trusted_schema=OFF; \
             PRAGMA busy_timeout=1000;",
        )
        .map_err(|_| RepositoryError::SafeguardUnavailable)?;
    let query_only: i64 = pragma_value(connection, "query_only")?;
    let foreign_keys: i64 = pragma_value(connection, "foreign_keys")?;
    let trusted_schema: i64 = pragma_value(connection, "trusted_schema")?;
    let busy_timeout: i64 = pragma_value(connection, "busy_timeout")?;
    if query_only != 1
        || foreign_keys != 1
        || trusted_schema != 0
        || busy_timeout != BUSY_TIMEOUT_MS
    {
        return Err(RepositoryError::SafeguardUnavailable);
    }
    let journal_mode: String = connection
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .map_err(|_| RepositoryError::SafeguardUnavailable)?;
    if journal_mode.eq_ignore_ascii_case("wal") {
        return Err(RepositoryError::WalModeRejected);
    }
    Ok(())
}

/// Reads one integer connection setting.
fn pragma_value(connection: &Connection, name: &str) -> Result<i64, RepositoryError> {
    connection
        .query_row(&format!("PRAGMA {name}"), [], |row| row.get(0))
        .map_err(|_| RepositoryError::SafeguardUnavailable)
}

/// Classifies, reads and verifies the repository inside one read transaction.
///
/// The transaction is completed before the verified identity is returned. No
/// database is adopted, repaired or migrated, and no schema statement is run.
fn verify_within_read_transaction(
    connection: &mut Connection,
    binding: &impl super::provisioning::RepositoryPair,
    deployment: &DeploymentRoot,
) -> Result<VerifiedRepositoryIdentity, RepositoryError> {
    // BEGIN DEFERRED. The first read fixes the snapshot, and every check below
    // runs inside it.
    let transaction = connection
        .transaction()
        .map_err(|_| RepositoryError::DatabaseUnreadable)?;
    match classify_schema(&transaction).map_err(sanitize_database_error)? {
        SchemaCompatibility::FoundationV2 => {}
        SchemaCompatibility::LegacyV1 => return Err(RepositoryError::UnsupportedSchemaVersion(1)),
        SchemaCompatibility::Unsupported(version) => {
            return Err(RepositoryError::UnsupportedSchemaVersion(version))
        }
        SchemaCompatibility::Unrecognized => {
            return Err(RepositoryError::UnsupportedSchemaVersion(0))
        }
        SchemaCompatibility::Invalid => {
            return Err(RepositoryError::InvalidSchema(
                "the database structure does not match the trusted foundation".to_owned(),
            ))
        }
    }
    let record = read_repository_identity(&transaction).map_err(sanitize_database_error)?;
    let identity = verify_repository_identity(binding, &record, deployment.path())?;
    transaction
        .commit()
        .map_err(|_| RepositoryError::DatabaseUnreadable)?;
    Ok(identity)
}

/// Replaces a raw SQLite error with a fixed category.
///
/// SQLite messages can carry SQL text, object names, identifiers and paths,
/// and the driver error exposes them through `Display`, `Debug` and its source
/// chain. Typed repository classifications are preserved unchanged, so a
/// caller still learns whether the schema was unsupported, invalid or a
/// binding mismatch.
pub(super) fn sanitize_database_error(error: RepositoryError) -> RepositoryError {
    match error {
        RepositoryError::Sqlite(_) => RepositoryError::DatabaseUnreadable,
        other => other,
    }
}

/// Reopen the committed foundation independently while setup still owns
/// the writer lock. All normal header, sidecar and transaction checks apply.
pub(super) fn verify_fresh(
    lock: &RepositoryWriterLock,
    grant: &ma_identity::ProvisioningGrant,
    deployment: &DeploymentRoot,
    workspace: &str,
) -> Result<ma_identity::ActivationEvidence, RepositoryError> {
    lock.revalidate_physical_association(grant, deployment)?;
    let database = lock.database();
    let expected = PhysicalIdentity::capture(database, Expected::RegularFile)?;
    inspect_database_file(database, expected)?;
    let mut connection = open_read_only(database)?;
    configure_safeguards(&connection)?;
    let identity = verify_within_read_transaction(&mut connection, grant, deployment)?;
    if identity.workspace_id() != workspace {
        return Err(RepositoryError::BindingMismatch("workspace"));
    }
    let evidence = ma_identity::ActivationEvidence::try_from(&connection)
        .map_err(|_| RepositoryError::BindingMismatch("creation audit"))?;
    drop(connection);
    lock.revalidate_physical_association(grant, deployment)?;
    Ok(evidence)
}
