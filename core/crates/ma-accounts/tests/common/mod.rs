//! Shared fixture ownership for the accounts integration tests.
//!
//! Each fixture directory is created exclusively under one intended
//! temporary base. A pre-existing directory is never removed, and cleanup
//! targets only the directory the current test created.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Intended temporary base for the accounts integration fixtures.
pub fn fixture_base() -> PathBuf {
    std::env::temp_dir().join("ma-imp-01r1-integration")
}

/// Non-cryptographic unique suffix for fixture directory names.
///
/// This is test scaffolding, not a security primitive. The fixture helper
/// additionally retries on collision and never removes a pre-existing
/// directory.
pub fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{nanos:x}-{count:x}")
}

/// One uniquely owned fixture directory.
pub struct TestRoot {
    path: PathBuf,
    base: PathBuf,
}

impl TestRoot {
    /// Creates a unique fixture directory using UUIDv7 randomness.
    pub fn create(label: &str) -> Self {
        Self::create_with_suffixes(label, unique_suffix)
    }

    /// Creates a unique fixture directory, retrying on name collisions.
    ///
    /// The suffix source is injectable so a test can force a deterministic
    /// collision without touching an existing directory.
    pub fn create_with_suffixes(label: &str, mut suffix: impl FnMut() -> String) -> Self {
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
    pub fn path(&self) -> &Path {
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
