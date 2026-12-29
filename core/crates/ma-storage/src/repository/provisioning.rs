//! Fresh personal setup only. No adoption, implicit retry or partial cleanup.
use super::identity::RepositoryIdentityRecord;
use super::paths::{
    validate_reference_component, verified_chain, verified_component, Expected, PhysicalIdentity,
};
use super::{RepositoryError, RepositoryWriterLock};
use ma_identity::{DeploymentRoot, ProvisioningGrant, VerifiedRepositoryBinding};
use rusqlite::{Connection, OpenFlags};
use std::fs::{self, OpenOptions};
use std::path::Path;

/// Only these two trusted types may supply identity to the shared checks.
/// Runtime inspection still requires an active VerifiedRepositoryBinding.
pub(super) trait RepositoryPair: sealed::Sealed {
    fn lease_source(&self) -> ma_identity::approval_store::LeaseSource<'_>;
    fn repository_id(&self) -> &str;
    fn owner_user_id(&self) -> &str;
    fn owner_principal_id(&self) -> &str;
    fn repository_kind(&self) -> &str;
    fn root_ref(&self) -> &str;
    fn database_ref(&self) -> &str;
    fn is_bound_to_deployment(&self, root: &Path) -> bool;
}
mod sealed {
    pub trait Sealed {}
    impl Sealed for ma_identity::VerifiedRepositoryBinding {}
    impl Sealed for ma_identity::ProvisioningGrant {}
}
impl RepositoryPair for VerifiedRepositoryBinding {
    fn lease_source(&self) -> ma_identity::approval_store::LeaseSource<'_> {
        ma_identity::approval_store::LeaseSource::Active(self)
    }
    fn repository_id(&self) -> &str {
        self.repository_id()
    }
    fn owner_user_id(&self) -> &str {
        self.owner_user_id()
    }
    fn owner_principal_id(&self) -> &str {
        self.owner_principal_id()
    }
    fn repository_kind(&self) -> &str {
        self.repository_kind()
    }
    fn root_ref(&self) -> &str {
        self.root_ref()
    }
    fn database_ref(&self) -> &str {
        self.database_ref()
    }
    fn is_bound_to_deployment(&self, root: &Path) -> bool {
        self.is_bound_to_deployment(root)
    }
}
impl RepositoryPair for ProvisioningGrant {
    fn lease_source(&self) -> ma_identity::approval_store::LeaseSource<'_> {
        ma_identity::approval_store::LeaseSource::Setup(self)
    }
    fn repository_id(&self) -> &str {
        self.repository_id()
    }
    fn owner_user_id(&self) -> &str {
        self.owner_user_id()
    }
    fn owner_principal_id(&self) -> &str {
        self.owner_principal_id()
    }
    fn repository_kind(&self) -> &str {
        "user"
    }
    fn root_ref(&self) -> &str {
        self.root_ref()
    }
    fn database_ref(&self) -> &str {
        self.database_ref()
    }
    fn is_bound_to_deployment(&self, root: &Path) -> bool {
        self.is_bound_to_deployment(root)
    }
}

fn exclusive_dir(path: &Path, shared: bool) -> Result<(), RepositoryError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => {}
        Err(e) if shared && e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(RepositoryError::ConnectionUnavailable),
    }
    verified_component(path, Expected::Directory)
}

fn fresh_file(path: &Path) -> Result<PhysicalIdentity, RepositoryError> {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| RepositoryError::ConnectionUnavailable)?;
    let metadata = file
        .metadata()
        .map_err(|_| RepositoryError::ConnectionUnavailable)?;
    Ok(PhysicalIdentity::from_metadata(&metadata))
}

/// The empty exclusive placeholder lets the existing writer-lock validator
/// capture the file identity before SQLite is allowed to open it.
pub(super) fn prepare(
    grant: &ProvisioningGrant,
    deployment: &DeploymentRoot,
) -> Result<(RepositoryWriterLock, ma_identity::ActivationEvidence), RepositoryError> {
    if !grant.is_bound_to_deployment(deployment.path()) {
        return Err(RepositoryError::BindingMismatch("deployment"));
    }
    validate_reference_component(grant.repository_id())?;
    let root_ref = format!("repositories/{}", grant.repository_id());
    if grant.root_ref() != root_ref
        || grant.database_ref() != format!("{root_ref}/.state/repository.sqlite3")
    {
        return Err(RepositoryError::BindingMismatch("references"));
    }
    verified_chain(deployment.path(), Expected::Directory)?;
    let parent = deployment.path().join("repositories");
    exclusive_dir(&parent, true)?;
    let root = parent.join(grant.repository_id());
    exclusive_dir(&root, false)?;
    let state = root.join(".state");
    exclusive_dir(&state, false)?;
    let locks = state.join("locks");
    exclusive_dir(&locks, false)?;
    let lock_path = locks.join("writer.lock");
    let lock_id = fresh_file(&lock_path)?;
    let database = state.join("repository.sqlite3");
    let file_id = fresh_file(&database)?;
    let lock = super::writer_lock::acquire_repository_writer_lock(grant, deployment)?;
    if PhysicalIdentity::capture(&lock_path, Expected::RegularFile)? != lock_id
        || PhysicalIdentity::capture(lock.database(), Expected::RegularFile)? != file_id
    {
        return Err(RepositoryError::LockChanged);
    }
    let workspace = crate::ids::new_uuid7();
    let record = RepositoryIdentityRecord::new(
        grant.repository_id(),
        &workspace,
        grant.owner_user_id(),
        &chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
    )?;
    let mut connection = Connection::open_with_flags(
        lock.database(),
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| RepositoryError::ConnectionUnavailable)?;
    lock.revalidate_physical_association(grant, deployment)?;
    super::schema_v2::initialize_operational_v2(&mut connection, &record)?;
    super::search::install_on_provisioning(&mut connection)?;
    connection
        .close()
        .map_err(|_| RepositoryError::ConnectionUnavailable)?;
    let evidence = super::opening::verify_fresh(&lock, grant, deployment, &workspace)?;
    Ok((lock, evidence))
}
