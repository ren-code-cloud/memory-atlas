//! Accounts SQLite storage foundation.
//!
//! This crate owns the deployment-level accounts database described by the
//! approved MA-ORG-06 design and S18-01 to S18-15, extracted from
//! `ma-storage` by MA-IMP-03B under AUTH-01-01:
//!
//! - one `accounts.sqlite3` at a deployment data root,
//! - fourteen application tables at schema version 1,
//! - an exclusive accounts writer lock held for the store lifetime,
//! - transactional schema migration with explicit identity validation,
//! - mandatory audit coupling for privileged mutations.
//!
//! It deliberately does not construct `HumanPrincipal`, `AgentPrincipal`,
//! `AuthorizationEvidence`, `VerifiedDecision` or `RecoveryProof`. Trusted
//! identity construction belongs to `ma-identity`, which depends on this
//! crate. This crate does not implement authentication flows, organization
//! administration, grant authorization or repository opening.
//!
//! There is no unrestricted public audit insertion and no public audit event
//! constructor. The only audit writer is the crate-private insertion inside a
//! controlled mutation transaction.
//!
//! ```compile_fail
//! use ma_accounts::{AccountsStore, AuditContext};
//!
//! fn bypass(store: &mut AccountsStore, context: AuditContext) {
//!     store.insert_audit(context).expect("unrestricted audit insertion");
//! }
//! ```

//! Explicit-salt hashing is not part of the public credential factory.
//!
//! ```compile_fail,E0624
//! use ma_accounts::PasswordPolicy;
//!
//! fn hash(policy: &PasswordPolicy) -> ma_accounts::PasswordCredential {
//!     policy
//!         .hash_with_salt("correct horse battery staple", &[7u8; 16])
//!         .unwrap()
//! }
//! ```

mod audit;
mod clock;
mod credential;
mod email;
mod error;
mod ids;
mod integration;
mod migrations;
mod password;
mod provisioning;
mod rate_limit;
mod schema;
mod session;
mod store;

#[cfg(test)]
mod accounts_audit_tests;
#[cfg(test)]
mod accounts_constraint_tests;
#[cfg(test)]
mod accounts_migration_tests;
#[cfg(test)]
mod plan_tests;
#[cfg(test)]
pub(crate) mod test_support;
#[cfg(test)]
mod tests;

pub use audit::{AuditContext, AuditDetailField, AuditDetails, LoginFailureReason};
pub use clock::{add_seconds, canonical_timestamp, now_timestamp};
pub use credential::validate_password_credential_material;
pub use email::{EmailError, EmailIdentifier};
pub use error::AccountsError;
pub use integration::{integration_token_hash, IntegrationRecord};
pub use password::{
    PasswordCredential, PasswordError, PasswordPolicy, PasswordVerification, ARGON2_ITERATIONS,
    ARGON2_MEMORY_KIB, ARGON2_OUTPUT_BYTES, ARGON2_PARALLELISM, ARGON2_SALT_BYTES,
    MAX_ARGON2_ITERATIONS, MAX_ARGON2_MEMORY_KIB, MAX_ARGON2_PARALLELISM, MAX_PHC_BYTES,
    PASSWORD_MAX_BYTES, PASSWORD_MAX_CHARS, PASSWORD_MIN_CHARS,
};
pub use provisioning::{ActivationEvidence, DecisionFence, RepositoryReservation};
pub use rate_limit::{
    delay_after_threshold, progressive_delay_seconds, AuthenticationReservation,
    RateLimitReservation, AUTHENTICATION_WINDOW_SECONDS, MAX_PROGRESSIVE_DELAY_SECONDS,
};
pub use schema::{
    ACCOUNTS_APPLICATION_ID, ACCOUNTS_DB_FILENAME, ACCOUNTS_LOCK_RELATIVE_PATH,
    ACCOUNTS_SCHEMA_VERSION,
};
pub use session::{
    subject_digest, MaintenanceOutcome, OwnedRevocation, SessionInsertOutcome, SessionResolution,
    SessionRotation, SessionRow, SessionTermination, MAX_ACTIVE_SESSIONS, SESSION_ABSOLUTE_SECONDS,
    SESSION_IDLE_SECONDS,
};
pub use store::{
    approved_table_names, validate_repository_reference, validate_repository_reference_pair,
    AccountsStore, AuditEventRow, BootstrapRecord, ConnectionSettings, NewBootstrapAccount,
    NewUser, PasswordCredentialRecord, RepositoryRegistryRow, UserRow, VerifiedPassword,
};
