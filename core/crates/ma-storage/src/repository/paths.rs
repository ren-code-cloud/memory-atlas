//! Read-only physical repository path validation (MA-IMP-05A-2A).
//!
//! The only inputs are a trusted `ma-identity` binding and the deployment root
//! the caller already resolved. References are derived from the binding's
//! repository id and must match it exactly. Every physical component is
//! inspected with non-following metadata before canonicalization, and
//! containment is checked on whole path components afterwards.
//!
//! This module creates nothing, repairs nothing, opens no database, runs no
//! SQLite statement and takes no lock. Residual filesystem races between
//! inspection and later use remain. They are documented, not claimed away.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use super::provisioning::RepositoryPair;

use super::RepositoryError;

/// The exact canonical references accepted by this unit.
const REFERENCES_DIRECTORY: &str = "repositories";
const STATE_DIRECTORY: &str = ".state";
const DATABASE_FILE: &str = "repository.sqlite3";

/// Typed physical path failure. It never carries a path or an OS message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathValidationError {
    /// The deployment root is not a local absolute directory.
    InvalidDeploymentRoot,
    /// A derived reference is not one safe relative component.
    MalformedReference,
    /// A required component does not exist.
    MissingComponent,
    /// A directory component is something else.
    NotADirectory,
    /// The database is not an existing regular file.
    NotARegularFile,
    /// A component is a symbolic link, junction or other reparse point.
    RedirectedComponent,
    /// A canonicalized path left its validated parent.
    ContainmentEscape,
    /// Metadata could not be read.
    MetadataUnavailable,
}

impl fmt::Display for PathValidationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::InvalidDeploymentRoot => "the deployment root is not a local absolute directory",
            Self::MalformedReference => "a repository reference is not one safe path component",
            Self::MissingComponent => "a required repository path component is missing",
            Self::NotADirectory => "a repository path component is not a directory",
            Self::NotARegularFile => "the repository database is not a regular file",
            Self::RedirectedComponent => "a repository path component is a link or reparse point",
            Self::ContainmentEscape => "the repository path escapes its validated parent",
            Self::MetadataUnavailable => "repository path metadata is unavailable",
        })
    }
}

/// The validated physical locations of one personal repository.
///
/// Private fields, private constructor, no `Default`, `Deserialize`,
/// `Serialize` or `From`. It is produced only by
/// [`validate_repository_paths`] after every component passed inspection. It
/// carries no file handle, no open database and no lock.
pub struct ValidatedRepositoryPaths {
    repository_root: PathBuf,
    state_directory: PathBuf,
    database: PathBuf,
}

impl ValidatedRepositoryPaths {
    /// Private constructor. Only the validator in this module calls it.
    fn new(repository_root: PathBuf, state_directory: PathBuf, database: PathBuf) -> Self {
        Self {
            repository_root,
            state_directory,
            database,
        }
    }

    pub fn repository_root(&self) -> &Path {
        &self.repository_root
    }

    pub fn state_directory(&self) -> &Path {
        &self.state_directory
    }

    pub fn database(&self) -> &Path {
        &self.database
    }
}

impl fmt::Debug for ValidatedRepositoryPaths {
    /// Diagnostics never disclose the filesystem layout.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ValidatedRepositoryPaths")
            .field("repository_root", &"<validated>")
            .field("state_directory", &"<validated>")
            .field("database", &"<validated>")
            .finish()
    }
}

/// What one inspected component must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Expected {
    Directory,
    RegularFile,
}

/// Validates the physical layout of one bound personal repository.
///
/// The deployment check runs first, before any filesystem call. References are
/// derived from the trusted repository id and compared exactly. Each component
/// is then inspected without following links, and canonical containment is
/// checked by whole components. Nothing is created, opened or repaired.
pub(crate) fn validate_repository_paths(
    binding: &impl RepositoryPair,
    deployment_root: &Path,
) -> Result<ValidatedRepositoryPaths, RepositoryError> {
    // Trusted authority first. A mismatch is a binding error, never a
    // filesystem finding.
    if !binding.is_bound_to_deployment(deployment_root) {
        return Err(RepositoryError::BindingMismatch("deployment"));
    }

    // Exact canonical references, derived from the trusted id. The caller
    // cannot select a repository path, owner or identity.
    validate_reference_component(binding.repository_id())?;
    let root_ref = format!("{REFERENCES_DIRECTORY}/{}", binding.repository_id());
    if binding.root_ref() != root_ref {
        return Err(RepositoryError::BindingMismatch("root_ref"));
    }
    let database_ref = format!("{root_ref}/{STATE_DIRECTORY}/{DATABASE_FILE}");
    if binding.database_ref() != database_ref {
        return Err(RepositoryError::BindingMismatch("database_ref"));
    }

    // The deployment root is already trusted and absolute, but every physical
    // component is still inspected without following links.
    if !deployment_root.is_absolute() || !platform_path_is_local(deployment_root) {
        return Err(path_error(PathValidationError::InvalidDeploymentRoot));
    }
    verified_chain(deployment_root, Expected::Directory)?;

    let repositories = deployment_root.join(REFERENCES_DIRECTORY);
    verified_component(&repositories, Expected::Directory)?;
    let repository_root = repositories.join(binding.repository_id());
    verified_component(&repository_root, Expected::Directory)?;
    let state_directory = repository_root.join(STATE_DIRECTORY);
    verified_component(&state_directory, Expected::Directory)?;
    let database = state_directory.join(DATABASE_FILE);
    verified_component(&database, Expected::RegularFile)?;

    // Canonical containment by whole components, never by string prefix. The
    // chain is checked link by link so an in-deployment redirection to a
    // sibling repository is rejected too.
    let canonical_deployment = canonical(deployment_root)?;
    let canonical_repositories = canonical(&repositories)?;
    let canonical_root = canonical(&repository_root)?;
    let canonical_state = canonical(&state_directory)?;
    let canonical_database = canonical(&database)?;
    let contained = canonical_repositories.starts_with(&canonical_deployment)
        && canonical_root.starts_with(&canonical_repositories)
        && canonical_state.starts_with(&canonical_root)
        && canonical_database.starts_with(&canonical_state);
    if !contained {
        return Err(path_error(PathValidationError::ContainmentEscape));
    }

    Ok(ValidatedRepositoryPaths::new(
        canonical_root,
        canonical_state,
        canonical_database,
    ))
}

/// Rejects a derived reference that is not exactly one safe path component.
pub(super) fn validate_reference_component(value: &str) -> Result<(), RepositoryError> {
    let unsafe_text = value.is_empty()
        || value == "."
        || value == ".."
        || value.chars().any(|character| {
            matches!(character, '/' | '\\' | '\0' | ':') || character.is_control()
        })
        || value.starts_with(' ')
        || value.ends_with('.')
        || value.ends_with(' ')
        || reserved_platform_name(value);
    let single_component = {
        let mut components = Path::new(value).components();
        matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(part)), None) if part == std::ffi::OsStr::new(value)
        )
    };
    if unsafe_text || !single_component {
        return Err(path_error(PathValidationError::MalformedReference));
    }
    Ok(())
}

/// Walks one absolute path from its root, checking every component with
/// non-following metadata. Parent traversal is rejected before any filesystem
/// call.
pub(super) fn verified_chain(path: &Path, expected: Expected) -> Result<(), RepositoryError> {
    if !path.is_absolute() {
        return Err(path_error(PathValidationError::InvalidDeploymentRoot));
    }
    let mut current = PathBuf::new();
    let mut components = path.components().peekable();
    while let Some(component) = components.next() {
        match component {
            Component::RootDir | Component::Prefix(_) => current.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(path_error(PathValidationError::MalformedReference))
            }
            Component::Normal(part) => {
                current.push(part);
                let target = if components.peek().is_none() {
                    expected
                } else {
                    Expected::Directory
                };
                verified_component(&current, target)?;
            }
        }
    }
    Ok(())
}

/// Inspects one existing component without following links.
pub(super) fn verified_component(path: &Path, expected: Expected) -> Result<(), RepositoryError> {
    inspect_component(path, expected).map(|_| ())
}

/// Inspects one existing component with non-following metadata, rejecting
/// redirections and wrong types, and returns the inspected metadata.
fn inspect_component(
    path: &Path,
    expected: Expected,
) -> Result<std::fs::Metadata, RepositoryError> {
    let metadata = std::fs::symlink_metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => path_error(PathValidationError::MissingComponent),
        _ => path_error(PathValidationError::MetadataUnavailable),
    })?;
    let file_type = metadata.file_type();
    if is_redirect(file_type, &metadata) {
        return Err(path_error(PathValidationError::RedirectedComponent));
    }
    match expected {
        Expected::Directory if !file_type.is_dir() => {
            Err(path_error(PathValidationError::NotADirectory))
        }
        Expected::RegularFile if !file_type.is_file() => {
            Err(path_error(PathValidationError::NotARegularFile))
        }
        _ => Ok(metadata),
    }
}

/// Physical identity of one inspected component.
///
/// Unix compares the device and inode, the strongest identity the platform
/// exposes. Windows has no stable file index through the standard library, so
/// it compares the supported metadata fields and detects a replacement only
/// when one of them differs. The same residual race as the rest of this module
/// applies: a replacement that reproduces every compared attribute is not
/// detectable.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PhysicalIdentity {
    device: u64,
    inode: u64,
}

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PhysicalIdentity {
    attributes: u32,
    creation_time: u64,
    last_write_time: u64,
    size: u64,
}

impl PhysicalIdentity {
    /// Captures the identity of one existing component after re-checking its
    /// non-following metadata, redirection status and expected type.
    pub(super) fn capture(path: &Path, expected: Expected) -> Result<Self, RepositoryError> {
        inspect_component(path, expected).map(|metadata| Self::from_metadata(&metadata))
    }

    /// Identity of metadata already read from a path or an open handle.
    pub(super) fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                device: metadata.dev(),
                inode: metadata.ino(),
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            Self {
                attributes: metadata.file_attributes(),
                creation_time: metadata.creation_time(),
                last_write_time: metadata.last_write_time(),
                size: metadata.file_size(),
            }
        }
    }
}

/// A symbolic link on every platform, plus any Windows reparse point, which
/// includes junctions that `is_symlink` does not report.
fn is_redirect(file_type: std::fs::FileType, metadata: &std::fs::Metadata) -> bool {
    if file_type.is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        return metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        false
    }
}

/// Canonicalizes one already-inspected path.
pub(super) fn canonical(path: &Path) -> Result<PathBuf, RepositoryError> {
    std::fs::canonicalize(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => path_error(PathValidationError::MissingComponent),
        _ => path_error(PathValidationError::MetadataUnavailable),
    })
}

pub(super) fn path_error(reason: PathValidationError) -> RepositoryError {
    RepositoryError::InvalidPath(reason)
}

/// Only a plain local disk path is accepted. UNC, device and verbatim
/// prefixes bypass normal path processing and are rejected.
#[cfg(windows)]
fn platform_path_is_local(path: &Path) -> bool {
    use std::path::Prefix;
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
    )
}

#[cfg(not(windows))]
fn platform_path_is_local(path: &Path) -> bool {
    path.has_root()
}

/// Windows device names redirect to devices regardless of the containing
/// directory, so they are never accepted as one path component.
#[cfg(windows)]
fn reserved_platform_name(value: &str) -> bool {
    let upper = value.to_ascii_uppercase();
    let base = upper.split('.').next().unwrap_or("");
    matches!(base, "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && base.as_bytes()[3].is_ascii_digit()
            && base.as_bytes()[3] != b'0')
}

#[cfg(not(windows))]
fn reserved_platform_name(_value: &str) -> bool {
    false
}
