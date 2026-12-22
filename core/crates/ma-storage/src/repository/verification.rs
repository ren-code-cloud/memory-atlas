//! Trusted binding against the operational repository identity (MA-IMP-05A-1C).
//!
//! This module proves database-record consistency between a trusted
//! `ma-identity` binding and the persisted v2 identity row. It makes no
//! filesystem call and does not prove that a physical repository exists at the
//! recorded paths. Physical path verification belongs to MA-IMP-05A-2.

use std::fmt;
use std::path::{Path, PathBuf};

use super::provisioning::RepositoryPair;

use super::identity::RepositoryIdentityRecord;
use super::RepositoryError;

/// Consistency-proven repository identity.
///
/// Private fields, private constructor, no serialization and no conversion.
/// It is produced only by [`verify_repository_identity`] after a trusted
/// binding and the operational identity row agree. It carries no file handle
/// and proves no physical repository was opened.
pub struct VerifiedRepositoryIdentity {
    repository_id: String,
    owner_user_id: String,
    owner_principal_id: String,
    workspace_id: String,
    repository_kind: String,
    root_ref: String,
    database_ref: String,
    deployment_root: PathBuf,
}

impl VerifiedRepositoryIdentity {
    /// Private constructor. Only the verifier in this module calls it.
    #[allow(clippy::too_many_arguments)]
    fn new(
        repository_id: String,
        owner_user_id: String,
        owner_principal_id: String,
        workspace_id: String,
        repository_kind: String,
        root_ref: String,
        database_ref: String,
        deployment_root: PathBuf,
    ) -> Result<Self, RepositoryError> {
        if repository_id.is_empty()
            || owner_user_id.is_empty()
            || owner_principal_id.is_empty()
            || workspace_id.is_empty()
            || repository_kind != "user"
            || root_ref.is_empty()
            || database_ref.is_empty()
            || root_ref == database_ref
            || deployment_root.as_os_str().is_empty()
        {
            return Err(RepositoryError::MalformedIdentity(
                "verified identity fields are invalid".to_owned(),
            ));
        }
        Ok(Self {
            repository_id,
            owner_user_id,
            owner_principal_id,
            workspace_id,
            repository_kind,
            root_ref,
            database_ref,
            deployment_root,
        })
    }

    pub fn repository_id(&self) -> &str {
        &self.repository_id
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }

    pub fn owner_principal_id(&self) -> &str {
        &self.owner_principal_id
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }

    pub fn repository_kind(&self) -> &str {
        &self.repository_kind
    }

    pub fn root_ref(&self) -> &str {
        &self.root_ref
    }

    pub fn database_ref(&self) -> &str {
        &self.database_ref
    }

    /// Exact comparison against the deployment root the binding was resolved
    /// against. No filesystem call is made.
    pub fn is_bound_to_deployment(&self, deployment_root: &Path) -> bool {
        self.deployment_root == deployment_root
    }
}

impl fmt::Debug for VerifiedRepositoryIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VerifiedRepositoryIdentity")
            .field("repository_id", &self.repository_id)
            .field("owner_user_id", &self.owner_user_id)
            .field("owner_principal_id", &self.owner_principal_id)
            .field("workspace_id", &self.workspace_id)
            .field("repository_kind", &self.repository_kind)
            .field("root_ref", &self.root_ref)
            .field("database_ref", &self.database_ref)
            .field("deployment", &"<bound>")
            .finish()
    }
}

/// Verifies the operational identity row against a trusted binding.
///
/// This is a consistency proof over database records only: the deployment
/// check compares the path the binding was resolved against, and the
/// reference checks compare canonical strings. No path is opened, created,
/// resolved or canonicalized. A physical repository check belongs to
/// MA-IMP-05A-2.
///
/// Errors are typed and fail closed. There is no fallback authorization and
/// no implicit adoption of a mismatched record.
pub(crate) fn verify_repository_identity(
    binding: &impl RepositoryPair,
    record: &RepositoryIdentityRecord,
    deployment_root: &Path,
) -> Result<VerifiedRepositoryIdentity, RepositoryError> {
    if !binding.is_bound_to_deployment(deployment_root) {
        return Err(RepositoryError::BindingMismatch("deployment"));
    }
    if binding.repository_id() != record.repository_id() {
        return Err(RepositoryError::BindingMismatch("repository_id"));
    }
    if binding.owner_user_id() != record.owner_id() {
        return Err(RepositoryError::BindingMismatch("owner_user_id"));
    }
    if binding.repository_kind() != record.repository_kind() {
        return Err(RepositoryError::BindingMismatch("repository_kind"));
    }
    let expected_root = format!("repositories/{}", record.repository_id());
    if binding.root_ref() != expected_root {
        return Err(RepositoryError::BindingMismatch("root_ref"));
    }
    let expected_database = format!("{expected_root}/.state/repository.sqlite3");
    if binding.database_ref() != expected_database {
        return Err(RepositoryError::BindingMismatch("database_ref"));
    }
    if record.layout_version() != 2 {
        return Err(RepositoryError::IncompatibleLayout(record.layout_version()));
    }
    // The reader already rejects this, but a verified identity never carries a
    // workspace equal to the repository id.
    if record.workspace_id() == record.repository_id() {
        return Err(RepositoryError::MalformedIdentity(
            "workspace_id equals repository_id".to_owned(),
        ));
    }
    VerifiedRepositoryIdentity::new(
        record.repository_id().to_owned(),
        binding.owner_user_id().to_owned(),
        binding.owner_principal_id().to_owned(),
        record.workspace_id().to_owned(),
        record.repository_kind().to_owned(),
        binding.root_ref().to_owned(),
        binding.database_ref().to_owned(),
        deployment_root.to_path_buf(),
    )
}
