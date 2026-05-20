use clap_complete::engine::CompletionCandidate;
use std::ffi::OsStr;

use crate::commands::helpers::list_jig_names;
use crate::config::resolve_config;

/// Complete existing jig names by scanning the meta/ directory.
///
/// Uses the standard config resolution chain (env > config file > default)
/// to find the jig root. Cannot observe --root flags on the current command
/// line (clap-rs/clap#5784).
pub fn complete_jig_name(current: &OsStr) -> Vec<CompletionCandidate> {
    let Some(current) = current.to_str() else {
        return Vec::new();
    };
    let Ok(config) = resolve_config(None, None) else {
        return Vec::new();
    };
    let Ok(names) = list_jig_names(&config.root) else {
        return Vec::new();
    };
    names
        .into_iter()
        .filter(|name| name.starts_with(current))
        .map(CompletionCandidate::new)
        .collect()
}

/// Complete VM names by scanning symlinks in the mount directory.
///
/// Uses the standard config resolution chain to find mount_dir.
pub fn complete_vm_name(current: &OsStr) -> Vec<CompletionCandidate> {
    let Some(current) = current.to_str() else {
        return Vec::new();
    };
    let Ok(config) = resolve_config(None, None) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&config.mount_dir) else {
        return Vec::new();
    };
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_symlink() {
            continue;
        }
        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
            if name.starts_with(current) {
                candidates.push(CompletionCandidate::new(name.to_string()));
            }
        }
    }
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn setup_jig_root() -> TempDir {
        let dir = TempDir::new().unwrap();
        let meta = dir.path().join("meta");
        std::fs::create_dir_all(&meta).unwrap();
        for name in &["alpha", "bravo", "charlie", "april"] {
            let content = format!(
                r#"schema = 1

[jig]
name = "{name}"
state = "active"
created = "2026-01-01T00:00:00Z"

[[repos]]
name = "r"
source = "/tmp/r"
writable = true
"#
            );
            std::fs::write(meta.join(format!("{name}.toml")), content).unwrap();
        }
        dir
    }

    #[test]
    fn test_complete_jig_name_all() {
        let dir = setup_jig_root();
        std::env::set_var("JIG_ROOT", dir.path());
        let results = complete_jig_name(OsStr::new(""));
        let names: Vec<_> = results.iter().map(|c| c.get_value().to_str().unwrap()).collect();
        assert!(names.contains(&"alpha"));
        assert!(names.contains(&"bravo"));
        assert!(names.contains(&"charlie"));
        assert!(names.contains(&"april"));
        std::env::remove_var("JIG_ROOT");
    }

    #[test]
    fn test_complete_jig_name_prefix() {
        let dir = setup_jig_root();
        std::env::set_var("JIG_ROOT", dir.path());
        let results = complete_jig_name(OsStr::new("a"));
        let names: Vec<_> = results.iter().map(|c| c.get_value().to_str().unwrap()).collect();
        assert!(names.contains(&"alpha"));
        assert!(names.contains(&"april"));
        assert!(!names.contains(&"bravo"));
        assert!(!names.contains(&"charlie"));
        std::env::remove_var("JIG_ROOT");
    }

    #[test]
    fn test_complete_jig_name_no_match() {
        let dir = setup_jig_root();
        std::env::set_var("JIG_ROOT", dir.path());
        let results = complete_jig_name(OsStr::new("z"));
        assert!(results.is_empty());
        std::env::remove_var("JIG_ROOT");
    }

    #[test]
    fn test_complete_vm_name() {
        let dir = TempDir::new().unwrap();
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&mount).unwrap();

        // Create symlinks that look like VM attachments
        let target = dir.path().join("data");
        std::fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(&target, mount.join("vm-1")).unwrap();
        std::os::unix::fs::symlink(&target, mount.join("vm-2")).unwrap();
        std::os::unix::fs::symlink(&target, mount.join("dev-box")).unwrap();

        std::env::set_var("JIG_MOUNT_DIR", &mount);
        let results = complete_vm_name(OsStr::new("vm"));
        let names: Vec<_> = results.iter().map(|c| c.get_value().to_str().unwrap()).collect();
        assert!(names.contains(&"vm-1"));
        assert!(names.contains(&"vm-2"));
        assert!(!names.contains(&"dev-box"));
        std::env::remove_var("JIG_MOUNT_DIR");
    }
}
