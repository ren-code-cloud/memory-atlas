//! Crate-local test fixtures.
//!
//! Non-authoritative scaffolding. It carries no identity authority and is
//! compiled only for crate unit tests.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Serializes every test that reads or writes the deployment environment
/// variables (`MEMORY_ATLAS_DATA_ROOT` and `MEMORY_ATLAS_AUDIENCE`).
///
/// The process environment is shared by all tests in this binary, so a test
/// holds this lock for as long as its [`EnvGuard`]s are alive.
pub(crate) static ENV_LOCK: Mutex<()> = Mutex::new(());

/// One uniquely owned temporary directory.
pub(crate) struct TestRoot {
    path: PathBuf,
}

impl TestRoot {
    pub(crate) fn create(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join("ma-imp-03c-identity");
        std::fs::create_dir_all(&base).expect("create fixture base");
        for _ in 0..64 {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let count = COUNTER.fetch_add(1, Ordering::Relaxed);
            let candidate = base.join(format!(
                "{label}-{}-{nanos:x}-{count:x}",
                std::process::id()
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => return Self { path: candidate },
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("create fixture directory: {error}"),
            }
        }
        panic!("could not create a unique fixture directory");
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TestRoot {
    fn drop(&mut self) {
        if let Some(parent) = self.path.parent() {
            if parent.ends_with("ma-imp-03c-identity") {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
    }
}

/// Restores an environment variable when dropped.
pub(crate) struct EnvGuard {
    key: &'static str,
    previous: Option<OsString>,
}

impl EnvGuard {
    pub(crate) fn set(key: &'static str, value: &str) -> Self {
        Self::set_os(key, value)
    }

    /// Sets a variable to an arbitrary `OsStr`, including a non-Unicode value.
    pub(crate) fn set_os(key: &'static str, value: impl AsRef<OsStr>) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, previous }
    }

    pub(crate) fn remove(key: &'static str) -> Self {
        let previous = std::env::var_os(key);
        std::env::remove_var(key);
        Self { key, previous }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}
