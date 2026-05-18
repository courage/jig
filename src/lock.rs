//! File-based locking for concurrent bench operations.
//!
//! # Lock ordering (acquire in this order to prevent deadlocks)
//!
//! 1. **Global lock** (`<root>/.lock`) — serializes VM attach/detach/shelve
//! 2. **Per-bench lock** (`<root>/meta/<name>.lock`) — per-bench mutations
//! 3. **Source repo lock** (`<source>/.git/bench-merge.lock`) — merge operations
//!
//! Read-only commands (list, status, doctor) skip locks entirely.

use crate::error::BenchError;
use nix::fcntl::{Flock, FlockArg};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

pub struct FileLock {
    _file: Flock<File>,
    path: PathBuf,
}

impl FileLock {
    /// Acquire exclusive lock, non-blocking.
    /// Returns LockContention error if lock is already held.
    #[must_use = "lock is released when the returned FileLock is dropped"]
    pub fn try_acquire(path: &Path) -> Result<Self, BenchError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| BenchError::Io {
                context: format!("opening lock file {}", path.display()),
                source: e,
            })?;

        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(flock) => {
                tracing::debug!(path = %path.display(), "acquired exclusive lock");
                Ok(FileLock {
                    _file: flock,
                    path: path.to_owned(),
                })
            }
            Err(_) => Err(BenchError::LockContention {
                path: path.to_owned(),
            }),
        }
    }

    /// Acquire shared (read) lock, non-blocking.
    #[must_use = "lock is released when the returned FileLock is dropped"]
    pub fn try_acquire_shared(path: &Path) -> Result<Self, BenchError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| BenchError::Io {
                context: format!("opening lock file {}", path.display()),
                source: e,
            })?;

        match Flock::lock(file, FlockArg::LockSharedNonblock) {
            Ok(flock) => {
                tracing::debug!(path = %path.display(), "acquired shared lock");
                Ok(FileLock {
                    _file: flock,
                    path: path.to_owned(),
                })
            }
            Err(_) => Err(BenchError::LockContention {
                path: path.to_owned(),
            }),
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        tracing::debug!(path = %self.path.display(), "releasing lock");
        // Flock unlocks on drop automatically
    }
}

/// Lock path for the global lock.
pub fn global_lock_path(root: &Path) -> PathBuf {
    root.join(".lock")
}

/// Lock path for a per-bench lock (uses meta file).
pub fn bench_lock_path(root: &Path, name: &str) -> PathBuf {
    root.join("meta").join(format!("{name}.lock"))
}

/// Lock path for a source repo merge lock.
pub fn source_repo_lock_path(source: &Path) -> PathBuf {
    source.join(".git").join("bench-merge.lock")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_lock_acquire_and_release() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("test.lock");

        {
            let _lock = FileLock::try_acquire(&lock_path).unwrap();
            // Lock is held, second attempt should fail
            assert!(FileLock::try_acquire(&lock_path).is_err());
        }
        // Lock released on drop, should succeed now
        let _lock = FileLock::try_acquire(&lock_path).unwrap();
    }

    #[test]
    fn test_shared_locks_compatible() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("test.lock");

        let _lock1 = FileLock::try_acquire_shared(&lock_path).unwrap();
        // Second shared lock should succeed
        let _lock2 = FileLock::try_acquire_shared(&lock_path).unwrap();
    }

    #[test]
    fn test_shared_exclusive_conflict() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("test.lock");

        let _lock1 = FileLock::try_acquire_shared(&lock_path).unwrap();
        // Exclusive lock should fail while shared is held
        assert!(FileLock::try_acquire(&lock_path).is_err());
    }
}
