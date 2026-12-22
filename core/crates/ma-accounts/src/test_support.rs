//! Test-only fixture directories owned by the test that created them.
//!
//! A fixture directory is created exclusively under one intended temporary
//! base. Creation never removes a pre-existing directory, and a collision is
//! resolved by trying another unique name. Cleanup removes only the directory
//! this value created, and only while it is still a real directory directly
//! under the fixture base.

use std::path::{Path, PathBuf};

/// Intended temporary base for this crate's accounts fixtures.
pub(crate) fn fixture_base() -> PathBuf {
    std::env::temp_dir().join("ma-imp-01r1-unit")
}

/// One uniquely owned fixture directory.
pub(crate) struct TestRoot {
    path: PathBuf,
    base: PathBuf,
}

impl TestRoot {
    /// Creates a unique fixture directory using UUIDv7 randomness.
    pub(crate) fn create(label: &str) -> Self {
        Self::create_with_suffixes(label, crate::ids::new_uuid7)
    }

    /// Creates a unique fixture directory, retrying on name collisions.
    ///
    /// The suffix source is injectable so a test can force a deterministic
    /// collision without touching an existing directory.
    pub(crate) fn create_with_suffixes(label: &str, mut suffix: impl FnMut() -> String) -> Self {
        let base = fixture_base();
        std::fs::create_dir_all(&base).expect("create fixture base");
        for _ in 0..64 {
            let candidate = base.join(format!("{label}-{}-{}", std::process::id(), suffix()));
            match std::fs::create_dir(&candidate) {
                Ok(()) => {
                    return Self {
                        path: candidate,
                        base,
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory {}: {error}", candidate.display()),
            }
        }
        panic!("could not create a unique fixture directory for {label}");
    }

    /// The fixture directory path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for TestRoot {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        if self.path.parent() != Some(self.base.as_path()) {
            return;
        }
        match std::fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                let _ = std::fs::remove_dir_all(&self.path);
            }
            _ => {}
        }
    }
}
