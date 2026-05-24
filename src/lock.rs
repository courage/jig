//! File-based locking for concurrent jig operations.
//!
//! # Single global lock
//!
//! There is exactly one lock: the **global lock** at `<root>/.lock`. Every
//! mutating command (`create`, `fork`, `destroy`, `attach`, `detach`, `merge`,
//! `sync`, and `doctor --fix`) acquires it exclusively and non-blocking via
//! [`FileLock::try_acquire`], failing fast with [`JigError::LockContention`]
//! (exit code 2) when it is already held.
//!
//! Read-only commands (`list`, `status`, plain `doctor`) skip the lock
//! entirely. Because there is only one lock there is no acquisition order and
//! therefore no possibility of deadlock. The tradeoff is that all mutating
//! operations serialize on this single lock even across unrelated jigs — which
//! is acceptable since concurrent `jig` invocations are not a goal.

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

/// Lock path for the single global lock.
pub fn global_lock_path(root: &Path) -> PathBuf {
    root.join(".lock")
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

    /// A mutating command fails with LockContention (and changes no state) when
    /// the single global lock is already held. Demonstrates the single-lock
    /// model end to end: hold `<root>/.lock`, then invoke `create`.
    #[test]
    fn test_mutating_command_blocked_by_global_lock() {
        use crate::cli::OutputFormat;
        use crate::config::Config;

        let dir = TempDir::new().unwrap();
        let root = dir.path().to_owned();
        std::fs::create_dir_all(&root).unwrap();

        let config = Config {
            root: root.clone(),
            mount_dir: dir.path().join("mounts"),
            vmm: Default::default(),
        };

        // Hold the global lock in this process.
        let held = FileLock::try_acquire(&global_lock_path(&root)).unwrap();

        // create must fail fast with LockContention.
        let result = crate::commands::create::run(
            &config,
            "blocked-jig",
            None,
            &[],
            None,
            &OutputFormat::Human,
        );
        match result {
            Err(JigError::LockContention { path }) => {
                assert_eq!(path, global_lock_path(&root));
            }
            other => panic!("expected LockContention, got {other:?}"),
        }

        // No state change: the jig's metadata and data dir must not exist.
        assert!(!root.join("meta/blocked-jig.toml").exists());
        assert!(!root.join("data/blocked-jig").exists());

        drop(held);
    }
}
