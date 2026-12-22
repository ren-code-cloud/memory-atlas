//! Trusted existing-only repository writer lock (MA-IMP-05A-2B-1).
//!
//! This unit acquires the writer lock of one already-validated personal
//! repository. It creates nothing: the repository layout, the `.state/locks`
//! directory and the regular `writer.lock` file must already exist. It opens
//! no database, takes no SQLite lock and performs no adoption.
//!
//! The lock is the OS advisory lock already used by [`crate::lock`], taken
//! nonblocking and exclusively. The physical identity of the repository root,
//! the state directory, the database, the locks directory and the lock file
//! itself is captured before acquisition. After acquisition the components and
//! containment are validated again, the identities are compared, and the held
//! handle must match the validated lock identity. A detectable same-path
//! replacement is rejected and the guard is dropped.
//!
//! Residual assumption. Filesystem metadata is trusted between the checks and
//! later use. A same-path replacement that leaves every compared attribute
//! identical is not detectable, notably on platforms without inode identity.
//! No race-free guarantee is claimed.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use fs2::FileExt;
use ma_identity::DeploymentRoot;
#[cfg(test)]
use ma_identity::VerifiedRepositoryBinding;

use super::paths::{
    canonical, validate_repository_paths, verified_component, Expected, PhysicalIdentity,
};
use super::RepositoryError;
use crate::lock::WriterGuard;

/// The fixed lock location inside a validated repository state directory.
const LOCKS_DIRECTORY: &str = "locks";
const LOCK_FILE: &str = "writer.lock";

/// One held writer lock over a revalidated physical repository.
///
/// Private fields, private constructor, no `Clone`, `Default`, `From`,
/// `Serialize` or `Deserialize`. It exposes no raw file handle and no way to
/// extract one, so the held OS lock cannot be separated from the validated
/// paths. Dropping it releases the OS lock.
pub struct RepositoryWriterLock {
    paths: super::ValidatedRepositoryPaths,
    /// The successful post-acquisition identity evidence. Retained, never
    /// replaced by newly observed evidence.
    physical: PhysicalSnapshot,
    _guard: WriterGuard,
}

impl RepositoryWriterLock {
    fn new(
        paths: super::ValidatedRepositoryPaths,
        physical: PhysicalSnapshot,
        guard: WriterGuard,
    ) -> Self {
        Self {
            paths,
            physical,
            _guard: guard,
        }
    }

    pub fn repository_root(&self) -> &Path {
        self.paths.repository_root()
    }

    pub fn state_directory(&self) -> &Path {
        self.paths.state_directory()
    }

    pub fn database(&self) -> &Path {
        self.paths.database()
    }

    /// Revalidates the retained physical association of this held lock.
    ///
    /// Repeats the accepted path validation, lock-component checks and
    /// physical identity capture, then compares the result with the snapshot
    /// retained at acquisition. A mismatch is rejected and the baseline is
    /// never replaced by the newly observed evidence. No raw handle or
    /// snapshot leaves the storage boundary.
    pub(super) fn revalidate_physical_association(
        &self,
        binding: &impl super::provisioning::RepositoryPair,
        deployment: &DeploymentRoot,
    ) -> Result<(), RepositoryError> {
        let revalidated = validate_repository_paths(binding, deployment.path())?;
        if revalidated.repository_root() != self.paths.repository_root()
            || revalidated.state_directory() != self.paths.state_directory()
            || revalidated.database() != self.paths.database()
        {
            return Err(RepositoryError::LockChanged);
        }
        let (lock_path, canonical_lock) = validated_lock_path(revalidated.state_directory())
            .map_err(|_| RepositoryError::LockChanged)?;
        let current = PhysicalSnapshot::capture(&revalidated, &lock_path)
            .map_err(|_| RepositoryError::LockChanged)?;
        if current != self.physical {
            return Err(RepositoryError::LockChanged);
        }
        let canonical_state =
            canonical(revalidated.state_directory()).map_err(|_| RepositoryError::LockChanged)?;
        if !canonical_lock.starts_with(&canonical_state) {
            return Err(RepositoryError::LockChanged);
        }
        Ok(())
    }
}

impl std::fmt::Debug for RepositoryWriterLock {
    /// Diagnostics never disclose paths or the held file.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RepositoryWriterLock")
            .field("paths", &self.paths)
            .field("guard", &"<held>")
            .finish()
    }
}

/// The physical identity of every component the held lock depends on.
///
/// Captured before acquisition and again after revalidation against the same
/// validated paths. Any detectably replaced component makes the snapshots
/// differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PhysicalSnapshot {
    repository_root: PhysicalIdentity,
    state_directory: PhysicalIdentity,
    database: PhysicalIdentity,
    locks_directory: PhysicalIdentity,
    writer_lock: PhysicalIdentity,
}

impl PhysicalSnapshot {
    fn capture(
        paths: &super::ValidatedRepositoryPaths,
        lock_path: &Path,
    ) -> Result<Self, RepositoryError> {
        let locks_directory = lock_path.parent().ok_or(RepositoryError::LockUnavailable)?;
        Ok(Self {
            repository_root: PhysicalIdentity::capture(
                paths.repository_root(),
                Expected::Directory,
            )?,
            state_directory: PhysicalIdentity::capture(
                paths.state_directory(),
                Expected::Directory,
            )?,
            database: PhysicalIdentity::capture(paths.database(), Expected::RegularFile)?,
            locks_directory: PhysicalIdentity::capture(locks_directory, Expected::Directory)?,
            writer_lock: PhysicalIdentity::capture(lock_path, Expected::RegularFile)?,
        })
    }
}

/// Acquires the existing writer lock of one bound repository.
///
/// The only inputs are the trusted binding and the deployment root. Every
/// path is derived internally through the accepted 2A validator, so no caller
/// can select a repository path or identity.
pub(crate) fn acquire_repository_writer_lock(
    binding: &impl super::provisioning::RepositoryPair,
    deployment: &DeploymentRoot,
) -> Result<RepositoryWriterLock, RepositoryError> {
    acquire_inner(binding, deployment, &mut |_| {})
}

/// Test-only entry point. The hook observes the lock path after the OS lock is
/// held and before revalidation; it cannot skip a check. It does not exist in
/// production builds.
#[cfg(test)]
pub(super) fn acquire_with_hook(
    binding: &VerifiedRepositoryBinding,
    deployment: &DeploymentRoot,
    hook: &mut dyn FnMut(&Path),
) -> Result<RepositoryWriterLock, RepositoryError> {
    acquire_inner(binding, deployment, hook)
}

fn acquire_inner(
    binding: &impl super::provisioning::RepositoryPair,
    deployment: &DeploymentRoot,
    hook: &mut dyn FnMut(&Path),
) -> Result<RepositoryWriterLock, RepositoryError> {
    // B05: the deployment mismatch is rejected inside 2A before any access.
    let paths = validate_repository_paths(binding, deployment.path())?;

    // B07/B08: both lock components must already exist and must be safe.
    let (lock_path, canonical_lock) = validated_lock_path(paths.state_directory())?;

    // B1-R1-01: capture the physical identity of every component before the
    // lock is opened. This also re-checks their non-following metadata and
    // types.
    let before = PhysicalSnapshot::capture(&paths, &lock_path)?;

    // B10/B14: open the existing file only. No create, no truncate.
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => {
                super::paths::path_error(super::paths::PathValidationError::MissingComponent)
            }
            _ => RepositoryError::LockUnavailable,
        })?;

    // B10: exclusive, nonblocking. Contention stays distinct from failure.
    match file.try_lock_exclusive() {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
            return Err(RepositoryError::WriterBusy)
        }
        Err(_) => return Err(RepositoryError::LockUnavailable),
    }

    // B12: the guard owns the file from here, so every later error releases it.
    let acquired = PhysicalIdentity::from_metadata(
        &file
            .metadata()
            .map_err(|_| RepositoryError::LockUnavailable)?,
    );
    let guard = WriterGuard::from_locked_file(file);

    hook(&lock_path);

    // B11: the acquired file must still be the validated lock file.
    let on_disk =
        std::fs::symlink_metadata(&lock_path).map_err(|_| RepositoryError::LockChanged)?;
    if !on_disk.file_type().is_file() || acquired != PhysicalIdentity::from_metadata(&on_disk) {
        return Err(RepositoryError::LockChanged);
    }
    let now_canonical = canonical(&lock_path).map_err(|_| RepositoryError::LockChanged)?;
    if now_canonical != canonical_lock {
        return Err(RepositoryError::LockChanged);
    }

    // B11: repeat the full 2A validation and compare the association.
    let revalidated = validate_repository_paths(binding, deployment.path())?;
    if revalidated.repository_root() != paths.repository_root()
        || revalidated.state_directory() != paths.state_directory()
        || revalidated.database() != paths.database()
    {
        return Err(RepositoryError::LockChanged);
    }

    // B1-R1-01: the lock components must still be the validated ones, the
    // physical identity of every component must be unchanged, and the held
    // handle must be the file whose identity was validated.
    let (now_lock_path, now_canonical_lock) = validated_lock_path(revalidated.state_directory())
        .map_err(|_| RepositoryError::LockChanged)?;
    if now_lock_path != lock_path || now_canonical_lock != canonical_lock {
        return Err(RepositoryError::LockChanged);
    }
    let after = PhysicalSnapshot::capture(&revalidated, &now_lock_path)
        .map_err(|_| RepositoryError::LockChanged)?;
    if after != before || acquired != after.writer_lock {
        return Err(RepositoryError::LockChanged);
    }

    Ok(RepositoryWriterLock::new(revalidated, after, guard))
}

/// Validates the existing lock directory and file, and returns the lock path
/// with its canonical form.
fn validated_lock_path(state_directory: &Path) -> Result<(PathBuf, PathBuf), RepositoryError> {
    let locks = state_directory.join(LOCKS_DIRECTORY);
    verified_component(&locks, Expected::Directory)?;
    let lock_path = locks.join(LOCK_FILE);
    verified_component(&lock_path, Expected::RegularFile)?;
    let canonical_state = canonical(state_directory)?;
    let canonical_lock = canonical(&lock_path)?;
    if !canonical_lock.starts_with(&canonical_state) {
        return Err(RepositoryError::LockChanged);
    }
    Ok((lock_path, canonical_lock))
}
