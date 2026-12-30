//! Accounts store lifecycle, writer ownership and controlled primitives.
//!
//! The store never exposes its `rusqlite::Connection`, a transaction handle,
//! or a closure-based mutation hook. Callers use the narrow typed methods
//! below. Trusted principal and approval construction belongs to the future
//! `ma-identity` crate, not here.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use fs2::FileExt;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use crate::audit::{
    authentication_event, insert_authentication_audit, AuthenticationAuditContext, BOOTSTRAP_EVENT,
    PASSWORD_UPGRADED_EVENT,
};
#[cfg(test)]
use crate::audit::{insert_user_created_audit, user_created_event, AuditContext};
use crate::email::EmailIdentifier;
use crate::error::AccountsError;
use crate::ids::new_uuid7;
use crate::migrations::{
    application_table_names, initialize_schema, migrate_to_current, read_application_id,
    read_user_version, verify_schema,
};
use crate::password::{PasswordCredential, PasswordError, PasswordPolicy};
use crate::schema::{
    ACCOUNTS_APPLICATION_ID, ACCOUNTS_DB_FILENAME, ACCOUNTS_LOCK_RELATIVE_PATH,
    ACCOUNTS_SCHEMA_VERSION, TABLE_NAMES,
};

/// Initial busy timeout in milliseconds (S18-06).
const BUSY_TIMEOUT_MS: i64 = 5_000;

/// Input for the foundational audited user mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUser {
    pub user_id: String,
    pub principal_id: String,
    pub email: String,
    pub full_name: String,
    pub display_name: Option<String>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Stored user row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub user_id: String,
    pub principal_id: String,
    pub email: String,
    pub full_name: String,
    pub display_name: Option<String>,
    pub status: String,
    pub created_at: String,
    pub updated_at: String,
}

/// One persisted repository registry row, as untrusted persistence data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRegistryRow {
    pub repository_id: String,
    pub kind: String,
    pub owner_id: String,
    pub root_ref: String,
    pub database_ref: String,
    pub provisioning_state: String,
    pub created_at: String,
    pub activated_at: Option<String>,
}

/// Stored accounts audit row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEventRow {
    pub audit_id: String,
    pub occurred_at: String,
    pub event_type: String,
    pub request_id: String,
    pub actor_user_id: Option<String>,
    pub actor_principal_id: Option<String>,
    pub org_id: Option<String>,
    pub team_id: Option<String>,
    pub target_kind: String,
    pub target_id: String,
    pub result: String,
    pub details: String,
}

/// Opaque stored password credential record.
///
/// The PHC material is private and never rendered. This is an ordinary storage
/// fact. It carries no identity authority and cannot be converted into a
/// trusted principal.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordCredentialRecord {
    credential_id: String,
    user_id: String,
    credential: PasswordCredential,
    created_at: String,
    revoked_at: Option<String>,
}

impl PasswordCredentialRecord {
    pub(crate) fn from_row(row: &rusqlite::Row<'_>) -> Result<Self, rusqlite::Error> {
        Ok(Self {
            credential_id: row.get(0)?,
            user_id: row.get(1)?,
            credential: PasswordCredential::from_stored(row.get(2)?),
            created_at: row.get(3)?,
            revoked_at: row.get(4)?,
        })
    }

    pub fn credential_id(&self) -> &str {
        &self.credential_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    pub fn created_at(&self) -> &str {
        &self.created_at
    }

    pub fn revoked_at(&self) -> Option<&str> {
        self.revoked_at.as_deref()
    }

    pub fn is_revoked(&self) -> bool {
        self.revoked_at.is_some()
    }

    /// True when both records name the same row and the same stored
    /// credential.
    pub fn matches(&self, other: &Self) -> bool {
        self.credential_id == other.credential_id && self.credential == other.credential
    }

    /// Verifies a candidate password against this active record.
    ///
    /// A match produces an opaque [`VerifiedPassword`] capability. A mismatch
    /// produces `None`. The caller never sees the PHC material.
    pub fn verify(
        &self,
        password: &str,
        policy: &PasswordPolicy,
    ) -> Result<Option<VerifiedPassword>, PasswordError> {
        let verification = self.credential.verify(password, policy)?;
        if !verification.verified() {
            return Ok(None);
        }
        Ok(Some(VerifiedPassword {
            credential_id: self.credential_id.clone(),
            user_id: self.user_id.clone(),
            credential: self.credential.clone(),
            replacement: None,
            upgrade_target: None,
        }))
    }

    /// Verifies a candidate password and, when a safe non-downgrading target
    /// exists, prepares the replacement credential from the same password.
    ///
    /// The replacement is generated inside this call with a fresh random salt
    /// and is stored privately in the returned capability. No caller can
    /// substitute different replacement material, and the plaintext password
    /// is not retained.
    pub fn verify_and_prepare_upgrade(
        &self,
        password: &str,
        policy: &PasswordPolicy,
    ) -> Result<Option<VerifiedPassword>, PasswordError> {
        let verification = self.credential.verify(password, policy)?;
        if !verification.verified() {
            return Ok(None);
        }
        let upgrade_target = verification.upgrade_target().copied();
        let replacement = match upgrade_target {
            Some(target) => Some(target.hash_for_upgrade(password)?),
            None => None,
        };
        Ok(Some(VerifiedPassword {
            credential_id: self.credential_id.clone(),
            user_id: self.user_id.clone(),
            credential: self.credential.clone(),
            replacement,
            upgrade_target,
        }))
    }
}

impl std::fmt::Debug for PasswordCredentialRecord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PasswordCredentialRecord")
            .field("credential_id", &self.credential_id)
            .field("user_id", &self.user_id)
            .field("credential", &"<redacted>")
            .field("created_at", &self.created_at)
            .field("revoked_at", &self.revoked_at)
            .finish()
    }
}

/// Opaque proof that a password matched one stored credential.
///
/// Private fields and no public constructor. It records the credential
/// identity and, when a safe upgrade target exists, an internally generated
/// replacement bound to the same verified password. It is not authorization,
/// a session or an approval.
#[derive(Clone)]
pub struct VerifiedPassword {
    credential_id: String,
    user_id: String,
    credential: PasswordCredential,
    replacement: Option<PasswordCredential>,
    upgrade_target: Option<PasswordPolicy>,
}

impl VerifiedPassword {
    pub fn credential_id(&self) -> &str {
        &self.credential_id
    }

    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    /// Whether a live stored credential still corresponds to this verified
    /// capability.
    pub(crate) fn material_matches(&self, stored: &str) -> bool {
        self.credential.as_stored() == stored
            || self
                .replacement
                .as_ref()
                .is_some_and(|replacement| replacement.as_stored() == stored)
    }

    /// Whether a prepared, non-downgrading upgrade is attached.
    pub fn needs_upgrade(&self) -> bool {
        self.replacement.is_some()
    }
}

impl std::fmt::Debug for VerifiedPassword {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("VerifiedPassword")
            .field("credential_id", &self.credential_id)
            .field("user_id", &self.user_id)
            .field("credential", &"<redacted>")
            .field("needs_upgrade", &self.needs_upgrade())
            .finish()
    }
}

/// Input for the protected first-account bootstrap.
///
/// The credential is an opaque [`PasswordCredential`] produced by the approved
/// password policy. This type cannot carry arbitrary PHC text. Identifiers and
/// timestamps are generated by the store, not by the caller.
#[derive(Debug, Clone)]
pub struct NewBootstrapAccount {
    email: EmailIdentifier,
    full_name: String,
    display_name: Option<String>,
    password_credential: PasswordCredential,
}

impl NewBootstrapAccount {
    pub fn new(
        email: EmailIdentifier,
        full_name: impl Into<String>,
        display_name: Option<String>,
        password_credential: PasswordCredential,
    ) -> Self {
        Self {
            email,
            full_name: full_name.into(),
            display_name,
            password_credential,
        }
    }
}

/// Sanitized bootstrap outcome.
///
/// It carries no credential material and no trusted principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootstrapRecord {
    pub user_id: String,
    pub principal_id: String,
}

/// Measured connection configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionSettings {
    pub journal_mode: String,
    pub foreign_keys: bool,
    /// Raw `PRAGMA synchronous` value. 2 means FULL.
    pub synchronous: i64,
    pub busy_timeout_ms: i64,
    pub application_id: i32,
    pub schema_version: i64,
}

/// Exclusive advisory writer lock for one accounts data root.
struct AccountsWriterGuard {
    file: File,
}

impl AccountsWriterGuard {
    fn acquire(data_root: &Path) -> Result<Self, AccountsError> {
        let state_dir = data_root.join(".state");
        std::fs::create_dir_all(&state_dir)?;
        let path = data_root.join(ACCOUNTS_LOCK_RELATIVE_PATH);
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        match file.try_lock_exclusive() {
            Ok(()) => Ok(Self { file }),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                Err(AccountsError::LockContention)
            }
            Err(error) => Err(AccountsError::Io(error)),
        }
    }
}

impl Drop for AccountsWriterGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

/// One accounts store opened for exclusive writing.
///
/// Field order is deliberate. The connection drops before the writer lock is
/// surrendered.
pub struct AccountsStore {
    conn: Connection,
    _writer: AccountsWriterGuard,
    data_root: PathBuf,
}

impl std::fmt::Debug for AccountsStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccountsStore")
            .field("data_root", &self.data_root)
            .finish_non_exhaustive()
    }
}

impl AccountsStore {
    /// Offline operator recovery. Consumes the exclusively locked store.
    pub fn recover_personal_account(
        mut self,
        email: &EmailIdentifier,
        password: &str,
    ) -> Result<(), AccountsError> {
        let policy = PasswordPolicy::approved();
        let credential = policy.hash(password).map_err(|_| {
            AccountsError::InvalidInput("password rejected by creation policy".into())
        })?;
        let tx = self.conn.transaction()?;
        let user: Option<String> = tx
            .query_row(
                "SELECT user_id FROM users WHERE status='active' AND (SELECT count(*) FROM users)=1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let user = user.ok_or_else(|| {
            AccountsError::InvalidInput("recovery requires exactly one user who is active".into())
        })?;
        let now = now_rfc3339();
        let event = authentication_event(
            crate::audit::ACCOUNT_RECOVERED_EVENT,
            AuthenticationAuditContext {
                audit_id: &new_uuid7(),
                occurred_at: &now,
                request_id: &format!("account-recovery:{}", new_uuid7()),
                target_kind: "user",
                target_id: &user,
                reason: "offline-recovery",
                actor_user_id: None,
                actor_principal_id: None,
            },
        )?;
        tx.execute(
            "UPDATE users SET email=?1, updated_at=?2 WHERE user_id=?3",
            params![email.as_str(), now, user],
        )?;
        if tx.execute(
            "UPDATE user_credentials SET secret_material=?1
             WHERE user_id=?2 AND kind='password' AND revoked_at IS NULL",
            params![credential.as_stored(), user],
        )? != 1
        {
            return Err(AccountsError::CredentialChanged);
        }
        tx.execute(
            "UPDATE user_sessions SET revoked_at=?1 WHERE user_id=?2 AND revoked_at IS NULL",
            params![now, user],
        )?;
        tx.execute(
            "UPDATE password_reset_tokens SET consumed_at=?1 WHERE user_id=?2 AND consumed_at IS NULL",
            params![now, user],
        )?;
        insert_authentication_audit(&tx, &event).map_err(|_| AccountsError::AuditFailure)?;
        tx.commit()?;
        Ok(())
    }

    /// Creates a new accounts database at an explicitly chosen data root.
    ///
    /// Refuses when `accounts.sqlite3` already exists. An existing store
    /// opens through [`AccountsStore::open`].
    pub fn initialize(data_root: impl AsRef<Path>) -> Result<Self, AccountsError> {
        let data_root = data_root.as_ref();
        std::fs::create_dir_all(data_root)?;
        let data_root = std::fs::canonicalize(data_root)?;
        let writer = AccountsWriterGuard::acquire(&data_root)?;
        let path = data_root.join(ACCOUNTS_DB_FILENAME);
        if path.exists() {
            return Err(AccountsError::AlreadyExists(path));
        }
        let mut conn = Connection::open(&path)?;
        configure_connection(&conn)?;

        let application_id = read_application_id(&conn)?;
        let version = read_user_version(&conn)?;
        let tables = application_table_names(&conn)?;
        if application_id != 0 || version != 0 || !tables.is_empty() {
            return Err(AccountsError::InvalidInput(
                "refusing to initialize a database that already carries state".to_owned(),
            ));
        }

        initialize_schema(&mut conn)?;
        verify_schema(&conn)?;
        ensure_foreign_keys(&conn)?;

        Ok(Self {
            conn,
            _writer: writer,
            data_root,
        })
    }

    /// Opens an existing initialized accounts database for exclusive writing.
    ///
    /// Never creates a database. Rejects a file with a different application
    /// identifier, an uninitialized schema, an unsupported version, or an
    /// incomplete schema.
    pub fn open(data_root: impl AsRef<Path>) -> Result<Self, AccountsError> {
        let data_root = data_root.as_ref();
        let path = data_root.join(ACCOUNTS_DB_FILENAME);
        if !data_root.is_dir() || !path.is_file() {
            return Err(AccountsError::NotFound(path));
        }
        let data_root = std::fs::canonicalize(data_root)?;
        let writer = AccountsWriterGuard::acquire(&data_root)?;
        let mut conn = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;

        // Identity first. No persistent pragma runs before the file is known
        // to be an accounts database.
        let found = read_application_id(&conn)?;
        if found != ACCOUNTS_APPLICATION_ID {
            return Err(AccountsError::WrongApplicationId {
                expected: ACCOUNTS_APPLICATION_ID,
                found,
            });
        }
        let version = read_user_version(&conn)?;
        if version > ACCOUNTS_SCHEMA_VERSION {
            return Err(AccountsError::UnsupportedSchemaVersion(version));
        }
        if version < 1 {
            return Err(AccountsError::UninitializedDatabase);
        }

        // Compatibility is established before any persistent journal-mode
        // change when the database is already at the current version. A
        // pending migration verifies its result after the ladder runs.
        if version == ACCOUNTS_SCHEMA_VERSION {
            verify_schema(&conn)?;
        }
        configure_connection(&conn)?;
        ensure_foreign_keys(&conn)?;
        migrate_to_current(&mut conn)?;

        Ok(Self {
            conn,
            _writer: writer,
            data_root,
        })
    }

    /// Canonical data root this store was opened against.
    pub fn data_root(&self) -> &Path {
        &self.data_root
    }

    /// Accounts database path.
    pub fn database_path(&self) -> PathBuf {
        self.data_root.join(ACCOUNTS_DB_FILENAME)
    }

    /// Accounts writer lock path.
    pub fn lock_path(&self) -> PathBuf {
        self.data_root.join(ACCOUNTS_LOCK_RELATIVE_PATH)
    }

    /// Current `PRAGMA user_version`.
    pub fn schema_version(&self) -> Result<i64, AccountsError> {
        read_user_version(&self.conn)
    }

    /// Current `PRAGMA application_id`.
    pub fn application_id(&self) -> Result<i32, AccountsError> {
        read_application_id(&self.conn)
    }

    /// SQLite library version compiled into the test and build environment.
    pub fn sqlite_version(&self) -> &'static str {
        rusqlite::version()
    }

    /// Measured connection configuration.
    pub fn settings(&self) -> Result<ConnectionSettings, AccountsError> {
        let journal_mode: String = self
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        let foreign_keys: i64 = self
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        let synchronous: i64 = self
            .conn
            .query_row("PRAGMA synchronous", [], |row| row.get(0))?;
        let busy_timeout_ms: i64 = self
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))?;
        Ok(ConnectionSettings {
            journal_mode,
            foreign_keys: foreign_keys != 0,
            synchronous,
            busy_timeout_ms,
            application_id: read_application_id(&self.conn)?,
            schema_version: read_user_version(&self.conn)?,
        })
    }

    /// Application table names in the opened database.
    pub fn table_names(&self) -> Result<Vec<String>, AccountsError> {
        application_table_names(&self.conn)
    }

    /// Runs `PRAGMA foreign_key_check` and fails when any violation exists.
    pub fn check_integrity(&self) -> Result<(), AccountsError> {
        ensure_foreign_keys(&self.conn)
    }

    /// Advances the schema ladder when a supported step is pending.
    pub fn migrate(&mut self) -> Result<(), AccountsError> {
        migrate_to_current(&mut self.conn)
    }

    /// Inserts one user and its mandatory audit event in one transaction.
    ///
    /// Either both rows commit or neither does. The authoritative audit
    /// fields (event type, target kind, target identity and result) are
    /// derived from the mutation; the caller cannot supply or override them.
    /// This is the reference primitive for the S18-09 coupling. It is not an
    /// administration endpoint.
    #[cfg(test)]
    pub(crate) fn create_user_with_audit(
        &mut self,
        user: &NewUser,
        context: &AuditContext,
    ) -> Result<(), AccountsError> {
        // Context is validated and the authoritative event is built before
        // any row is persisted.
        let event = user_created_event(&user.user_id, context)?;
        let transaction = self.conn.transaction()?;
        transaction.execute(
            "INSERT INTO users(user_id, principal_id, email, full_name, display_name, status, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                user.user_id,
                user.principal_id,
                user.email,
                user.full_name,
                user.display_name,
                user.status,
                user.created_at,
                user.updated_at,
            ],
        )?;
        insert_user_created_audit(&transaction, &event, &user.user_id)?;
        transaction.commit()?;
        Ok(())
    }

    /// Reads one user by identifier.
    pub fn user(&self, user_id: &str) -> Result<Option<UserRow>, AccountsError> {
        let mut statement = self.conn.prepare(
            "SELECT user_id, principal_id, email, full_name, display_name, status, created_at, updated_at \
             FROM users WHERE user_id = ?1",
        )?;
        let mut rows = statement.query(params![user_id])?;
        match rows.next()? {
            Some(row) => Ok(Some(user_from_row(row)?)),
            None => Ok(None),
        }
    }

    /// Reads one audit event by identifier.
    pub fn audit_event(&self, audit_id: &str) -> Result<Option<AuditEventRow>, AccountsError> {
        let mut statement = self.conn.prepare(
            "SELECT audit_id, occurred_at, event_type, request_id, actor_user_id, actor_principal_id, \
                    org_id, team_id, target_kind, target_id, result, details \
             FROM accounts_audit_events WHERE audit_id = ?1",
        )?;
        let mut rows = statement.query(params![audit_id])?;
        match rows.next()? {
            Some(row) => Ok(Some(AuditEventRow {
                audit_id: row.get(0)?,
                occurred_at: row.get(1)?,
                event_type: row.get(2)?,
                request_id: row.get(3)?,
                actor_user_id: row.get(4)?,
                actor_principal_id: row.get(5)?,
                org_id: row.get(6)?,
                team_id: row.get(7)?,
                target_kind: row.get(8)?,
                target_id: row.get(9)?,
                result: row.get(10)?,
                details: row.get(11)?,
            })),
            None => Ok(None),
        }
    }

    /// Whether protected first-account bootstrap is still permitted.
    ///
    /// It is permitted only when the deployment has no account, credential,
    /// organization, invite, session or repository rows and no recorded
    /// bootstrap audit. A previously initialized deployment is therefore not
    /// treated as empty merely because its user rows disappeared.
    pub fn bootstrap_permitted(&self) -> Result<bool, AccountsError> {
        bootstrap_permitted_on(&self.conn)
    }

    /// Resolves one account by normalized email.
    ///
    /// Every stored email is normalized with the same authoritative function.
    /// Zero matches return `None`; more than one match is an ambiguity and
    /// fails closed. This scans the users table because schema version 1 has
    /// no expression index on the normalized form; the scan is bounded by the
    /// number of accounts in this deployment.
    pub fn find_user_by_normalized_email(
        &self,
        email: &EmailIdentifier,
    ) -> Result<Option<UserRow>, AccountsError> {
        let mut matches = matching_users(&self.conn, email)?;
        match matches.len() {
            0 => Ok(None),
            1 => Ok(Some(matches.remove(0))),
            _ => Err(AccountsError::EmailCollision),
        }
    }

    /// The personal repository registry row for one owner, when present.
    ///
    /// Organization repositories are outside this lookup. The row is
    /// untrusted persistence data: it is validated before being returned, and
    /// an ambiguous duplicate fails closed. No repository path is touched.
    pub fn find_personal_repository(
        &self,
        owner_user_id: &str,
    ) -> Result<Option<RepositoryRegistryRow>, AccountsError> {
        if owner_user_id.is_empty() || owner_user_id.contains('\0') {
            return Err(AccountsError::InvalidInput(
                "owner user id must be nonempty and NUL-free".to_owned(),
            ));
        }
        let mut statement = self.conn.prepare(
            "SELECT repository_id, kind, owner_id, root_ref, database_ref, provisioning_state, created_at, activated_at \
             FROM repositories WHERE kind = 'user' AND owner_id = ?1 ORDER BY repository_id LIMIT 2",
        )?;
        let mut rows = statement.query(params![owner_user_id])?;
        let first = rows.next()?.map(repository_registry_from_row).transpose()?;
        if rows.next()?.is_some() {
            return Err(AccountsError::InconsistentSchema(
                "duplicate personal repository registry records".to_owned(),
            ));
        }
        match first {
            Some(row) => {
                validate_repository_registry_row(&row, owner_user_id)?;
                Ok(Some(row))
            }
            None => Ok(None),
        }
    }

    /// The active password credential for one user, when present.
    ///
    /// The returned record is opaque. PHC material never leaves the accounts
    /// crate.
    pub fn active_password_credential(
        &self,
        user_id: &str,
    ) -> Result<Option<PasswordCredentialRecord>, AccountsError> {
        let mut statement = self.conn.prepare(
            "SELECT credential_id, user_id, secret_material, created_at, revoked_at \
             FROM user_credentials \
             WHERE user_id = ?1 AND kind = 'password' AND revoked_at IS NULL \
             ORDER BY credential_id LIMIT 2",
        )?;
        let mut rows = statement.query(params![user_id])?;
        let first = rows.next()?.map(password_credential_from_row).transpose()?;
        if rows.next()?.is_some() {
            return Err(AccountsError::InconsistentSchema(
                "more than one active password credential for a user".to_owned(),
            ));
        }
        Ok(first)
    }

    /// One password credential by identifier, active or revoked.
    pub fn password_credential(
        &self,
        credential_id: &str,
    ) -> Result<Option<PasswordCredentialRecord>, AccountsError> {
        let mut statement = self.conn.prepare(
            "SELECT credential_id, user_id, secret_material, created_at, revoked_at \
             FROM user_credentials WHERE credential_id = ?1",
        )?;
        let mut rows = statement.query(params![credential_id])?;
        match rows.next()? {
            Some(row) => Ok(Some(password_credential_from_row(row)?)),
            None => Ok(None),
        }
    }

    /// Creates the first deployment account, its password credential and the
    /// mandatory bootstrap audit in one transaction.
    ///
    /// Eligibility is rechecked inside the transaction, so a concurrent or
    /// repeated attempt cannot create a second initial account. A failed
    /// credential or audit insert rolls back the user row.
    pub fn bootstrap_first_account(
        &mut self,
        account: &NewBootstrapAccount,
    ) -> Result<BootstrapRecord, AccountsError> {
        let full_name = account.full_name.trim();
        if full_name.is_empty() || full_name.len() > 256 {
            return Err(AccountsError::InvalidInput(
                "full name must be nonempty and at most 256 bytes".to_owned(),
            ));
        }
        if let Some(display_name) = &account.display_name {
            if display_name.trim().is_empty() || display_name.len() > 256 {
                return Err(AccountsError::InvalidInput(
                    "display name must be nonempty and at most 256 bytes".to_owned(),
                ));
            }
        }
        crate::credential::validate_password_credential_material(
            account.password_credential.as_stored(),
        )?;
        PasswordPolicy::approved()
            .check_credential(&account.password_credential)
            .map_err(|_| {
                AccountsError::InvalidInput(
                    "password credential does not meet the approved policy".to_owned(),
                )
            })?;

        let now = now_rfc3339();
        let user_id = new_uuid7();
        let principal_id = format!("human:{user_id}");
        let credential_id = new_uuid7();
        let audit_id = new_uuid7();
        let request_id = format!("bootstrap:{}", new_uuid7());
        let event = authentication_event(
            BOOTSTRAP_EVENT,
            AuthenticationAuditContext {
                audit_id: &audit_id,
                occurred_at: &now,
                request_id: &request_id,
                target_kind: "user",
                target_id: &user_id,
                reason: "first-account-bootstrap",
                actor_user_id: None,
                actor_principal_id: None,
            },
        )?;

        let transaction = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !bootstrap_permitted_on(&transaction)? {
            return Err(AccountsError::BootstrapAlreadyCompleted);
        }
        if !matching_users(&transaction, &account.email)?.is_empty() {
            return Err(AccountsError::EmailCollision);
        }

        transaction.execute(
            "INSERT INTO users(user_id, principal_id, email, full_name, display_name, status, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6, ?6)",
            params![
                user_id,
                principal_id,
                account.email.as_str(),
                full_name,
                account.display_name,
                now,
            ],
        )?;
        transaction.execute(
            "INSERT INTO user_credentials(credential_id, user_id, kind, provider, subject, secret_material, created_at, revoked_at) \
             VALUES (?1, ?2, 'password', NULL, NULL, ?3, ?4, NULL)",
            params![credential_id, user_id, account.password_credential.as_stored(), now],
        )?;
        insert_authentication_audit(&transaction, &event)
            .map_err(|_| AccountsError::AuditFailure)?;
        transaction.commit()?;

        Ok(BootstrapRecord {
            user_id,
            principal_id,
        })
    }

    /// Applies the prepared password upgrade and records the audit in the
    /// same transaction.
    ///
    /// The replacement is the one generated inside
    /// [`PasswordCredentialRecord::verify_and_prepare_upgrade`] for the same
    /// verified password. It is not a caller-supplied parameter. Inside the
    /// transaction the account status, credential ownership, revocation state
    /// and exact stored material are rechecked. A concurrently replaced or
    /// already upgraded credential returns
    /// [`AccountsError::CredentialChanged`].
    pub fn apply_verified_password_upgrade(
        &mut self,
        verified: &VerifiedPassword,
    ) -> Result<(), AccountsError> {
        let transaction = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        apply_verified_password_upgrade_on(&transaction, verified)?;
        transaction.commit()?;
        Ok(())
    }

    /// Crate-private immutable access to the authoritative connection.
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Crate-private mutable access to the authoritative connection.
    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Test-only read access to the private connection.
    #[cfg(test)]
    pub(crate) fn connection_for_test(&self) -> &Connection {
        &self.conn
    }
}

/// Applies a prepared password upgrade on an open transaction.
///
/// Shared by the standalone upgrade API and the login workflow so the
/// credential swap and its audit commit inside one transaction.
pub(crate) fn apply_verified_password_upgrade_on(
    connection: &Connection,
    verified: &VerifiedPassword,
) -> Result<(), AccountsError> {
    let replacement = verified
        .replacement
        .as_ref()
        .ok_or_else(|| AccountsError::InvalidInput("no prepared upgrade is attached".to_owned()))?;
    let target = verified.upgrade_target.ok_or_else(|| {
        AccountsError::InvalidInput("no non-downgrading upgrade target".to_owned())
    })?;
    target.check_upgrade_credential(replacement).map_err(|_| {
        AccountsError::InvalidInput(
            "replacement credential does not meet the upgrade target".to_owned(),
        )
    })?;
    if replacement == &verified.credential {
        return Err(AccountsError::InvalidInput(
            "replacement credential equals the stored credential".to_owned(),
        ));
    }

    let now = now_rfc3339();
    let audit_id = new_uuid7();
    let request_id = format!("password-upgrade:{}", new_uuid7());
    let event = authentication_event(
        PASSWORD_UPGRADED_EVENT,
        AuthenticationAuditContext {
            audit_id: &audit_id,
            occurred_at: &now,
            request_id: &request_id,
            target_kind: "credential",
            target_id: &verified.credential_id,
            reason: "parameter-upgrade",
            actor_user_id: None,
            actor_principal_id: None,
        },
    )?;

    let stored = connection
        .query_row(
            "SELECT c.user_id, u.status, c.secret_material, c.revoked_at \
             FROM user_credentials c JOIN users u ON u.user_id = c.user_id \
             WHERE c.credential_id = ?1 AND c.kind = 'password'",
            params![verified.credential_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            },
        )
        .optional()?
        .ok_or(AccountsError::CredentialChanged)?;
    let (user_id, status, material, revoked_at) = stored;
    if user_id != verified.user_id
        || revoked_at.is_some()
        || material != verified.credential.as_stored()
    {
        return Err(AccountsError::CredentialChanged);
    }
    if status != "active" {
        return Err(AccountsError::AccountUnavailable);
    }

    let updated = connection.execute(
        "UPDATE user_credentials SET secret_material = ?1 \
         WHERE credential_id = ?2 AND secret_material = ?3 AND revoked_at IS NULL",
        params![
            replacement.as_stored(),
            verified.credential_id,
            verified.credential.as_stored()
        ],
    )?;
    if updated != 1 {
        return Err(AccountsError::CredentialChanged);
    }
    insert_authentication_audit(connection, &event).map_err(|_| AccountsError::AuditFailure)?;
    Ok(())
}

/// Validates a repository root or database reference.
///
/// The logical-reference contract is:
///
/// - nonempty, relative to the deployment data root, `/` separators only;
/// - no absolute POSIX prefix, no Windows drive prefix and no backslash;
/// - no empty segment, no `.` segment, no `..` segment and no trailing
///   separator;
/// - no NUL or other control character.
///
/// This is text validation, not filesystem identity. It does not resolve
/// symlinks or junctions, does not normalize case or Unicode, and does not
/// prove that two references name different physical directories. Those
/// checks belong to S-15 pair binding and internal repository identity.
pub fn validate_repository_reference(reference: &str) -> Result<(), AccountsError> {
    if reference.is_empty() {
        return Err(AccountsError::InvalidInput(
            "repository reference must not be empty".to_owned(),
        ));
    }
    if reference.chars().any(char::is_control) {
        return Err(AccountsError::InvalidInput(
            "repository reference must not contain control characters".to_owned(),
        ));
    }
    if reference.starts_with('/') {
        return Err(AccountsError::InvalidInput(
            "repository reference must be relative".to_owned(),
        ));
    }
    let bytes = reference.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Err(AccountsError::InvalidInput(
            "repository reference must not carry a drive prefix".to_owned(),
        ));
    }
    if reference.contains('\\') {
        return Err(AccountsError::InvalidInput(
            "repository reference must use '/' separators".to_owned(),
        ));
    }
    if reference.ends_with('/') {
        return Err(AccountsError::InvalidInput(
            "repository reference must not end with '/'".to_owned(),
        ));
    }
    for segment in reference.split('/') {
        if segment.is_empty() {
            return Err(AccountsError::InvalidInput(
                "repository reference has an empty segment".to_owned(),
            ));
        }
        if segment == "." || segment == ".." {
            return Err(AccountsError::InvalidInput(
                "repository reference has a dot or parent segment".to_owned(),
            ));
        }
    }
    Ok(())
}

/// Validates one root and operational-database reference pair.
///
/// Both references must satisfy [`validate_repository_reference`], and they
/// must differ. Equal references would leave the repository root and its
/// operational database ambiguous.
pub fn validate_repository_reference_pair(
    root_ref: &str,
    database_ref: &str,
) -> Result<(), AccountsError> {
    validate_repository_reference(root_ref)?;
    validate_repository_reference(database_ref)?;
    if root_ref == database_ref {
        return Err(AccountsError::InvalidInput(
            "repository root and database references must differ".to_owned(),
        ));
    }
    Ok(())
}

fn configure_connection(conn: &Connection) -> Result<(), AccountsError> {
    conn.busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS as u64))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err(AccountsError::InvalidInput(format!(
            "could not enable WAL journal mode (got {mode:?})"
        )));
    }
    conn.execute_batch("PRAGMA synchronous = FULL;")?;
    Ok(())
}

fn ensure_foreign_keys(conn: &Connection) -> Result<(), AccountsError> {
    let mut statement = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = statement.query([])?;
    let mut violations = Vec::new();
    while let Some(row) = rows.next()? {
        let table: String = row.get(0)?;
        let rowid: Option<i64> = row.get(1)?;
        let parent: String = row.get(2)?;
        violations.push(format!("table={table} rowid={rowid:?} parent={parent}"));
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(AccountsError::ForeignKeyViolations(violations))
    }
}

/// Names of the approved application tables, for documentation checks.
pub fn approved_table_names() -> &'static [&'static str] {
    &TABLE_NAMES
}

pub(crate) const USER_COLUMNS: &str =
    "user_id, principal_id, email, full_name, display_name, status, created_at, updated_at";

fn user_from_row(row: &rusqlite::Row<'_>) -> Result<UserRow, rusqlite::Error> {
    Ok(UserRow {
        user_id: row.get(0)?,
        principal_id: row.get(1)?,
        email: row.get(2)?,
        full_name: row.get(3)?,
        display_name: row.get(4)?,
        status: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn repository_registry_from_row(
    row: &rusqlite::Row<'_>,
) -> Result<RepositoryRegistryRow, rusqlite::Error> {
    Ok(RepositoryRegistryRow {
        repository_id: row.get(0)?,
        kind: row.get(1)?,
        owner_id: row.get(2)?,
        root_ref: row.get(3)?,
        database_ref: row.get(4)?,
        provisioning_state: row.get(5)?,
        created_at: row.get(6)?,
        activated_at: row.get(7)?,
    })
}

/// Validates one registry row as untrusted data.
///
/// Every rule restates a schema invariant that this reader must not assume
/// held, because the row may predate a schema change or come from a damaged
/// database.
fn validate_repository_registry_row(
    row: &RepositoryRegistryRow,
    owner_user_id: &str,
) -> Result<(), AccountsError> {
    let inconsistent = |reason: &str| AccountsError::InconsistentSchema(reason.to_owned());
    if row.repository_id.is_empty() || row.repository_id.contains('\0') {
        return Err(inconsistent(
            "repository registry id must be nonempty and NUL-free",
        ));
    }
    if row.kind != "user" {
        return Err(inconsistent(
            "personal repository registry kind must be 'user'",
        ));
    }
    if row.owner_id != owner_user_id {
        return Err(inconsistent(
            "repository registry owner does not match the requested owner",
        ));
    }
    if !matches!(
        row.provisioning_state.as_str(),
        "provisioning" | "active" | "failed"
    ) {
        return Err(inconsistent(
            "repository provisioning state is not recognized",
        ));
    }
    if row.root_ref.is_empty() || row.root_ref.contains('\0') {
        return Err(inconsistent(
            "repository root reference must be nonempty and NUL-free",
        ));
    }
    if row.database_ref.is_empty() || row.database_ref.contains('\0') {
        return Err(inconsistent(
            "repository database reference must be nonempty and NUL-free",
        ));
    }
    if row.root_ref == row.database_ref {
        return Err(inconsistent(
            "repository root and database references must differ",
        ));
    }
    if row.created_at.is_empty() {
        return Err(inconsistent(
            "repository creation timestamp must be nonempty",
        ));
    }
    if (row.provisioning_state == "active") != row.activated_at.is_some() {
        return Err(inconsistent(
            "repository activation state and timestamp disagree",
        ));
    }
    Ok(())
}

fn password_credential_from_row(
    row: &rusqlite::Row<'_>,
) -> Result<PasswordCredentialRecord, rusqlite::Error> {
    PasswordCredentialRecord::from_row(row)
}

/// Every stored user whose email normalizes to the supplied identifier.
///
/// The normalization function is the same authoritative one used everywhere,
/// so stored case or whitespace variants resolve consistently.
fn matching_users(
    connection: &Connection,
    email: &EmailIdentifier,
) -> Result<Vec<UserRow>, AccountsError> {
    let sql = format!("SELECT {USER_COLUMNS} FROM users ORDER BY user_id");
    let mut statement = connection.prepare(&sql)?;
    let mut rows = statement.query([])?;
    let mut matches = Vec::new();
    while let Some(row) = rows.next()? {
        let user = user_from_row(row)?;
        if EmailIdentifier::parse(&user.email)
            .map(|stored| stored == *email)
            .unwrap_or(false)
        {
            matches.push(user);
        }
    }
    Ok(matches)
}

/// Whether first-account bootstrap is still permitted on this connection.
///
/// Any existing account-bearing state disqualifies bootstrap, including a
/// prior bootstrap audit whose user row was later removed.
fn bootstrap_permitted_on(connection: &Connection) -> Result<bool, AccountsError> {
    let occupied: i64 = connection.query_row(
        "SELECT (SELECT count(*) FROM users) \
              + (SELECT count(*) FROM user_credentials) \
              + (SELECT count(*) FROM user_sessions) \
              + (SELECT count(*) FROM invites) \
              + (SELECT count(*) FROM organizations) \
              + (SELECT count(*) FROM repositories)",
        [],
        |row| row.get(0),
    )?;
    if occupied != 0 {
        return Ok(false);
    }
    let bootstrap_events: i64 = connection.query_row(
        "SELECT count(*) FROM accounts_audit_events WHERE event_type = ?1",
        params![BOOTSTRAP_EVENT],
        |row| row.get(0),
    )?;
    Ok(bootstrap_events == 0)
}

pub(crate) fn now_rfc3339() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}
