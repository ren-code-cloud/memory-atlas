use std::fs::{File, OpenOptions};
use std::path::Path;

use fs2::FileExt;

use crate::error::StorageError;

/// Held single-writer lock for a repository.
///
/// The lock is an OS advisory lock taken through `fs2` (`flock` on Unix,
/// `LockFileEx` on Windows). The operating system releases it when the
/// holder process dies, including on `kill -9`. A `writer.lock` file left
/// on disk after a crash is not staleness and must never be treated as a
/// lock by existence alone. Dropping this guard releases the lock.
pub struct WriterGuard {
    file: File,
}

impl std::fmt::Debug for WriterGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriterGuard")
            .field("file", &self.file)
            .finish()
    }
}

impl WriterGuard {
    /// Try to acquire the exclusive writer lock for `repo_root`.
    ///
    /// Creates `.state/locks/` if needed. Contention is reported as
    /// [`StorageError::LockContention`] and never blocks.
    pub fn acquire(repo_root: &Path) -> Result<Self, StorageError> {
        let dir = repo_root.join(".state").join("locks");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("writer.lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        match file.try_lock_exclusive() {
            Ok(()) => Ok(Self { file }),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                Err(StorageError::LockContention)
            }
            Err(e) => Err(StorageError::Io(e)),
        }
    }

    /// Wraps a file whose exclusive OS lock the caller already holds.
    ///
    /// Crate-internal. It performs no locking and no validation of its own;
    /// the guard only releases the lock on drop.
    pub(crate) fn from_locked_file(file: File) -> Self {
        Self { file }
    }
}

impl Drop for WriterGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}
