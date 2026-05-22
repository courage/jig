//! File-based locking for concurrent jig operations.
//!
//! # Lock ordering (acquire in this order to prevent deadlocks)
//!
//! 1. **Global lock** (`<root>/.lock`) — serializes VM attach/detach/destroy
//! 2. **Per-jig lock** (`<root>/meta/<name>.lock`) — per-jig mutations
//! 3. **Source repo lock** (`<source>/.git/jig-merge.lock`) — merge operations
//!
//! Read-only commands (list, status, doctor) skip locks entirely.

use crate::error::JigError;
use nix::fcntl::{Flock, FlockArg};
use std::fs::{File, OpenOptions, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub struct FileLock {
    _file: Flock<File>,
    path: PathBuf,
}

impl FileLock {
    /// Acquire exclusive lock, non-blocking.
    /// Returns LockContention error if lock is already held.
    #[must_use = "lock is released when the returned FileLock is dropped"]
    pub fn try_acquire(path: &Path) -> Result<Self, JigError> {
        let file = open_lock_file(path)?;

        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(flock) => {
                tracing::debug!(path = %path.display(), "acquired exclusive lock");
                Ok(FileLock {
                    _file: flock,
                    path: path.to_owned(),
                })
            }
            Err(_) => Err(JigError::LockContention {
                path: path.to_owned(),
            }),
        }
    }

    /// Acquire shared (read) lock, non-blocking.
    #[must_use = "lock is released when the returned FileLock is dropped"]
    pub fn try_acquire_shared(path: &Path) -> Result<Self, JigError> {
        let file = open_lock_file(path)?;

        match Flock::lock(file, FlockArg::LockSharedNonblock) {
            Ok(flock) => {
                tracing::debug!(path = %path.display(), "acquired shared lock");
                Ok(FileLock {
                    _file: flock,
                    path: path.to_owned(),
                })
            }
            Err(_) => Err(JigError::LockContention {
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

/// Open (or create) a lock file, normalizing permissions to 0o644. Lock
/// files are pre-created by `jig create` as the regular user; the chmod
/// is a safety net for files created before that change. If the open
/// fails with `PermissionDenied`, attempt to delete the file and retry
/// (works when the parent directory is user-owned).
fn open_lock_file(path: &Path) -> Result<File, JigError> {
    let try_open = || {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
    };

    let file = match try_open() {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
            tracing::debug!(path = %path.display(), "lock file permission denied, attempting recovery");
            // Lock files live in user-owned directories, so we can delete
            // even root-owned files (deletion depends on parent dir perms).
            if std::fs::remove_file(path).is_ok() {
                tracing::debug!(path = %path.display(), "removed inaccessible lock file, retrying");
                try_open().map_err(|e| JigError::Io {
                    context: format!("opening lock file {} after recovery", path.display()),
                    source: e,
                })?
            } else {
                return Err(JigError::LockPermission {
                    path: path.to_owned(),
                });
            }
        }
        Err(e) => {
            return Err(JigError::Io {
                context: format!("opening lock file {}", path.display()),
                source: e,
            });
        }
    };

    // Best-effort: make the lock file world-writable so future processes
    // (root or regular user) can open it for locking.
    let _ = file.set_permissions(Permissions::from_mode(0o644));

    Ok(file)
}

/// Lock path for the global lock.
pub fn global_lock_path(root: &Path) -> PathBuf {
    root.join(".lock")
}

/// Lock path for a per-jig lock (uses meta file).
pub fn jig_lock_path(root: &Path, name: &str) -> PathBuf {
    root.join("meta").join(format!("{name}.lock"))
}

/// Lock path for a source repo merge lock.
pub fn source_repo_lock_path(source: &Path) -> PathBuf {
    source.join(".git").join("jig-merge.lock")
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

    #[test]
    fn test_lock_file_created_with_mode_644() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("test.lock");

        let _lock = FileLock::try_acquire(&lock_path).unwrap();

        let mode = std::fs::metadata(&lock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "lock file should have mode 0o644, got {mode:#o}");
    }

    #[test]
    fn test_lock_recovery_on_permission_denied() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("test.lock");

        // Create a file with mode 0o000 (unreadable/unwritable)
        std::fs::write(&lock_path, "").unwrap();
        std::fs::set_permissions(&lock_path, Permissions::from_mode(0o000)).unwrap();

        // try_acquire should recover by deleting and recreating
        let _lock = FileLock::try_acquire(&lock_path).unwrap();

        // Verify the recreated file has correct permissions
        let mode = std::fs::metadata(&lock_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
    }
}
