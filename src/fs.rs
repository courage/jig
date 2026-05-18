use crate::error::BenchError;
use std::path::{Path, PathBuf};

/// Result of a reflink copy attempt.
pub enum CopyResult {
    Reflinked,
    FullCopy,
}

/// Atomic symlink replacement: create symlink at temp path, rename over target.
/// This avoids a window where the target path is absent.
pub fn atomic_symlink(target: &Path, link_path: &Path) -> Result<(), BenchError> {
    let temp = link_path.with_extension(".tmp");
    // Remove stale temp if exists
    let _ = std::fs::remove_file(&temp);
    std::os::unix::fs::symlink(target, &temp).map_err(|e| BenchError::Io {
        context: format!(
            "creating symlink {} -> {}",
            temp.display(),
            target.display()
        ),
        source: e,
    })?;
    std::fs::rename(&temp, link_path).map_err(|e| BenchError::Io {
        context: format!("renaming symlink to {}", link_path.display()),
        source: e,
    })?;
    Ok(())
}

/// Reflink copy with detection. Runs cp --reflink=auto.
/// Returns whether reflink was actually used (for warning on fallback).
pub fn reflink_copy(src: &Path, dst: &Path) -> Result<CopyResult, BenchError> {
    // First try --reflink=always to detect support
    let reflink_result = std::process::Command::new("cp")
        .args(["--reflink=always", "-a"])
        .arg(src)
        .arg(dst)
        .output()
        .map_err(|e| BenchError::Io {
            context: format!("running cp for {}", src.display()),
            source: e,
        })?;

    if reflink_result.status.success() {
        return Ok(CopyResult::Reflinked);
    }

    // Fall back to --reflink=auto (full copy on non-btrfs)
    let auto_result = std::process::Command::new("cp")
        .args(["--reflink=auto", "-a"])
        .arg(src)
        .arg(dst)
        .output()
        .map_err(|e| BenchError::Io {
            context: format!("running cp for {}", src.display()),
            source: e,
        })?;

    if auto_result.status.success() {
        tracing::warn!(
            src = %src.display(),
            dst = %dst.display(),
            "Reflink not available; performed full copy. \
             For near-instant copies, use a btrfs filesystem."
        );
        return Ok(CopyResult::FullCopy);
    }

    let stderr = String::from_utf8_lossy(&auto_result.stderr);
    Err(BenchError::Command {
        context: format!("copying {} to {}", src.display(), dst.display()),
        detail: stderr.trim().to_string(),
    })
}

/// Rollback guard: deletes a directory on drop unless disarmed.
pub struct RollbackGuard {
    path: PathBuf,
    armed: bool,
}

impl RollbackGuard {
    pub fn new(path: PathBuf) -> Self {
        RollbackGuard { path, armed: true }
    }

    pub fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for RollbackGuard {
    fn drop(&mut self) {
        if self.armed {
            tracing::warn!(path = %self.path.display(), "Rolling back partial operation");
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// Remove all contents of a directory but keep the directory itself.
pub fn clear_directory(dir: &Path) -> Result<(), BenchError> {
    if !dir.exists() {
        return Ok(());
    }
    let entries = std::fs::read_dir(dir).map_err(|e| BenchError::Io {
        context: format!("reading directory {}", dir.display()),
        source: e,
    })?;
    for entry in entries {
        let entry = entry.map_err(|e| BenchError::Io {
            context: format!("reading entry in {}", dir.display()),
            source: e,
        })?;
        let path = entry.path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path).map_err(|e| BenchError::Io {
                context: format!("removing {}", path.display()),
                source: e,
            })?;
        } else {
            std::fs::remove_file(&path).map_err(|e| BenchError::Io {
                context: format!("removing {}", path.display()),
                source: e,
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_atomic_symlink() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = dir.path().join("link");

        atomic_symlink(&target, &link).unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::read_link(&link).unwrap(), target);

        // Replace existing symlink
        let target2 = dir.path().join("target2");
        std::fs::create_dir(&target2).unwrap();
        atomic_symlink(&target2, &link).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), target2);
    }

    #[test]
    fn test_rollback_guard_armed() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("to-rollback");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("file.txt"), "data").unwrap();

        {
            let _guard = RollbackGuard::new(path.clone());
            // guard drops here, should remove path
        }
        assert!(!path.exists());
    }

    #[test]
    fn test_rollback_guard_disarmed() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("to-keep");
        std::fs::create_dir(&path).unwrap();

        {
            let mut guard = RollbackGuard::new(path.clone());
            guard.disarm();
        }
        assert!(path.exists());
    }

    #[test]
    fn test_clear_directory() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("clearme");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("file1.txt"), "a").unwrap();
        std::fs::create_dir(target.join("subdir")).unwrap();
        std::fs::write(target.join("subdir").join("file2.txt"), "b").unwrap();

        clear_directory(&target).unwrap();
        assert!(target.exists()); // directory itself preserved
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0); // contents gone
    }
}
