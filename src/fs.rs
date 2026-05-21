use crate::error::JigError;
use std::path::{Path, PathBuf};

/// Result of a reflink copy attempt.
pub enum CopyResult {
    Reflinked,
    FullCopy,
}

/// Atomically write a file: write to a temp file in the same directory,
/// fsync, then rename over the target. Guarantees all-or-nothing semantics.
pub fn atomic_write_file(path: &Path, contents: &[u8]) -> Result<(), JigError> {
    use std::io::Write;

    let dir = path.parent().unwrap_or(Path::new("."));
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let temp_name = format!(".{}.{}.tmp", filename, std::process::id());
    let temp_path = dir.join(&temp_name);

    // Remove stale temp if exists
    let _ = std::fs::remove_file(&temp_path);

    let mut file = std::fs::File::create(&temp_path).map_err(|e| JigError::Io {
        context: format!("creating temp file {}", temp_path.display()),
        source: e,
    })?;
    file.write_all(contents).map_err(|e| {
        let _ = std::fs::remove_file(&temp_path);
        JigError::Io {
            context: format!("writing temp file {}", temp_path.display()),
            source: e,
        }
    })?;
    file.sync_all().map_err(|e| {
        let _ = std::fs::remove_file(&temp_path);
        JigError::Io {
            context: format!("syncing temp file {}", temp_path.display()),
            source: e,
        }
    })?;
    drop(file);

    std::fs::rename(&temp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&temp_path);
        JigError::Io {
            context: format!("renaming {} to {}", temp_path.display(), path.display()),
            source: e,
        }
    })?;

    // Best-effort: fsync parent directory for rename durability across power loss
    if let Ok(dir_file) = std::fs::File::open(dir) {
        let _ = dir_file.sync_all();
    }

    Ok(())
}

/// Atomic symlink replacement: create symlink at temp path, rename over target.
/// This avoids a window where the target path is absent.
pub fn atomic_symlink(target: &Path, link_path: &Path) -> Result<(), JigError> {
    let dir = link_path.parent().unwrap_or(Path::new("."));
    let filename = link_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("link");
    let temp_name = format!(".{}.{}.tmp", filename, std::process::id());
    let temp = dir.join(&temp_name);
    // Remove stale temp if exists
    let _ = std::fs::remove_file(&temp);
    std::os::unix::fs::symlink(target, &temp).map_err(|e| JigError::Io {
        context: format!(
            "creating symlink {} -> {}",
            temp.display(),
            target.display()
        ),
        source: e,
    })?;
    std::fs::rename(&temp, link_path).map_err(|e| JigError::Io {
        context: format!("renaming symlink to {}", link_path.display()),
        source: e,
    })?;
    Ok(())
}

/// Reflink copy with detection. Runs cp --reflink=auto.
/// Returns whether reflink was actually used (for warning on fallback).
pub fn reflink_copy(src: &Path, dst: &Path) -> Result<CopyResult, JigError> {
    // First try --reflink=always to detect support
    let reflink_result = std::process::Command::new("cp")
        .args(["--reflink=always", "-a"])
        .arg(src)
        .arg(dst)
        .output()
        .map_err(|e| JigError::Io {
            context: format!("running cp for {}", src.display()),
            source: e,
        })?;

    if reflink_result.status.success() {
        return Ok(CopyResult::Reflinked);
    }

    // Clean up partial destination from failed reflink=always attempt
    let _ = std::fs::remove_dir_all(dst);

    // Fall back to --reflink=auto (full copy on non-btrfs)
    let auto_result = std::process::Command::new("cp")
        .args(["--reflink=auto", "-a"])
        .arg(src)
        .arg(dst)
        .output()
        .map_err(|e| JigError::Io {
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
    Err(JigError::CopyFailed {
        context: format!("{} to {}", src.display(), dst.display()),
        detail: stderr.trim().to_string(),
    })
}

/// Rollback guard: deletes a directory on drop unless disarmed.
pub struct RollbackGuard {
    path: PathBuf,
    armed: bool,
}

impl RollbackGuard {
    #[must_use = "guard is disarmed only by calling .disarm()"]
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
///
/// Uses `entry.file_type()` (lstat semantics) to avoid following symlinks.
/// Symlinks are removed with `remove_file` (removes the link, not its target).
pub fn clear_directory(dir: &Path) -> Result<(), JigError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(JigError::Io {
                context: format!("reading directory {}", dir.display()),
                source: e,
            })
        }
    };
    for entry in entries {
        let entry = entry.map_err(|e| JigError::Io {
            context: format!("reading entry in {}", dir.display()),
            source: e,
        })?;
        let path = entry.path();
        let ft = entry.file_type().map_err(|e| JigError::Io {
            context: format!("reading file type of {}", path.display()),
            source: e,
        })?;
        if ft.is_dir() {
            std::fs::remove_dir_all(&path).map_err(|e| JigError::Io {
                context: format!("removing {}", path.display()),
                source: e,
            })?;
        } else {
            // Covers regular files AND symlinks (remove_file on a symlink
            // removes the link itself, not its target)
            std::fs::remove_file(&path).map_err(|e| JigError::Io {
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
    fn test_atomic_write_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("test.toml");

        atomic_write_file(&path, b"[jig]\nname = \"foo\"\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[jig]\nname = \"foo\"\n"
        );

        // Overwrite atomically
        atomic_write_file(&path, b"[jig]\nname = \"bar\"\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[jig]\nname = \"bar\"\n"
        );

        // No stale temp files should remain
        let temps: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .map(|n| n.ends_with(".tmp"))
                    .unwrap_or(false)
            })
            .collect();
        assert!(temps.is_empty(), "stale temp files found: {temps:?}");
    }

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

    #[test]
    fn test_clear_directory_does_not_follow_symlinks() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("clearme");
        std::fs::create_dir(&target).unwrap();

        // Create external directory and file that must NOT be deleted
        let external_dir = dir.path().join("external_dir");
        std::fs::create_dir(&external_dir).unwrap();
        std::fs::write(external_dir.join("precious.txt"), "important data").unwrap();
        let external_file = dir.path().join("external_file.txt");
        std::fs::write(&external_file, "also important").unwrap();

        // Create entries inside target dir
        std::fs::write(target.join("regular.txt"), "a").unwrap();
        std::fs::create_dir(target.join("subdir")).unwrap();

        // Symlink to external directory
        std::os::unix::fs::symlink(&external_dir, target.join("link_to_dir")).unwrap();
        // Symlink to external file
        std::os::unix::fs::symlink(&external_file, target.join("link_to_file")).unwrap();
        // Dangling symlink
        std::os::unix::fs::symlink(
            dir.path().join("nonexistent"),
            target.join("dangling_link"),
        )
        .unwrap();

        clear_directory(&target).unwrap();

        // Target dir is empty
        assert!(target.exists());
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);

        // External dir and file are intact
        assert!(external_dir.exists());
        assert_eq!(
            std::fs::read_to_string(external_dir.join("precious.txt")).unwrap(),
            "important data"
        );
        assert!(external_file.exists());
        assert_eq!(
            std::fs::read_to_string(&external_file).unwrap(),
            "also important"
        );
    }

    #[test]
    fn test_clear_directory_nonexistent() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("does_not_exist");
        // Should succeed without error
        clear_directory(&target).unwrap();
    }
}
