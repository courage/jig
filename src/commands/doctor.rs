use crate::cli::OutputFormat;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::exec::VmManager;
use std::collections::HashSet;

struct DoctorOutput {
    issues: Vec<String>,
    fixed: Vec<String>,
}

impl CommandOutput for DoctorOutput {
    fn print_human(&self) {
        if self.issues.is_empty() && self.fixed.is_empty() {
            println!("All clear. No issues found.");
        } else {
            if !self.fixed.is_empty() {
                println!("Fixed {} issue(s):\n", self.fixed.len());
                for (i, fix) in self.fixed.iter().enumerate() {
                    println!("  {}. {}", i + 1, fix);
                }
                if !self.issues.is_empty() {
                    println!();
                }
            }
            if !self.issues.is_empty() {
                println!("Found {} unfixed issue(s):\n", self.issues.len());
                for (i, issue) in self.issues.iter().enumerate() {
                    println!("  {}. {}", i + 1, issue);
                }
            }
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "issues": self.issues,
            "issue_count": self.issues.len(),
            "fixed": self.fixed,
            "fixed_count": self.fixed.len(),
        })
    }
}

pub fn run(config: &Config, fix: bool, format: &OutputFormat) -> Result<(), JigError> {
    // `doctor --fix` mutates on-disk state, so it takes the single global lock.
    // Plain `doctor` is read-only and stays lock-free.
    if fix {
        crate::commands::helpers::with_global_lock(config, || run_inner(config, fix, format))
    } else {
        run_inner(config, fix, format)
    }
}

fn run_inner(config: &Config, fix: bool, format: &OutputFormat) -> Result<(), JigError> {
    let mut issues = Vec::new();
    let mut fixed = Vec::new();

    // 1. Scan meta/ for all .toml files
    let meta_dir = config.root.join("meta");
    let mut meta_names: HashSet<String> = HashSet::new();
    if meta_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&meta_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        meta_names.insert(stem.to_string());

                        // Validate meta file parses correctly
                        match std::fs::read_to_string(&path) {
                            Ok(content) => {
                                if let Err(e) = toml::from_str::<crate::types::JigMeta>(&content)
                                {
                                    issues.push(format!(
                                        "Corrupt metadata: meta/{}.toml — {}",
                                        stem, e
                                    ));
                                }
                            }
                            Err(e) => {
                                issues
                                    .push(format!("Unreadable metadata: meta/{}.toml — {}", stem, e));
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Scan data/ for all directories
    let data_dir = config.root.join("data");
    let mut data_names: HashSet<String> = HashSet::new();
    if data_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&data_dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    if let Some(name) = entry.file_name().to_str() {
                        data_names.insert(name.to_string());
                    }
                }
            }
        }
    }

    // 3. Orphaned data: data dirs with no metadata
    for name in data_names.difference(&meta_names) {
        if fix {
            let trash_dir = config.root.join(".trash");
            let _ = std::fs::create_dir_all(&trash_dir);
            let src = data_dir.join(name);
            let dst = trash_dir.join(name);
            match std::fs::rename(&src, &dst) {
                Ok(()) => {
                    fixed.push(format!(
                        "Moved orphaned data directory data/{name}/ to .trash/{name}/"
                    ));
                }
                Err(e) => {
                    issues.push(format!(
                        "Orphaned data directory: data/{name}/ (failed to move: {e})"
                    ));
                }
            }
        } else {
            issues.push(format!(
                "Orphaned data directory: data/{name}/ (no matching metadata)"
            ));
        }
    }

    // 4. Orphaned meta: metadata with no data directory
    for name in meta_names.difference(&data_names) {
        if fix {
            let meta_file = meta_dir.join(format!("{name}.toml"));
            match std::fs::remove_file(&meta_file) {
                Ok(()) => {
                    fixed.push(format!("Removed orphaned metadata: meta/{name}.toml"));
                }
                Err(e) => {
                    issues.push(format!(
                        "Orphaned metadata: meta/{name}.toml (failed to remove: {e})"
                    ));
                }
            }
        } else {
            issues.push(format!(
                "Orphaned metadata: meta/{name}.toml (no matching data directory)"
            ));
        }
    }

    // 5. Scan mount_dir symlinks
    if config.mount_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&config.mount_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_symlink() {
                    let vm_name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("unknown");

                    match std::fs::read_link(&path) {
                        Ok(target) => {
                            if !target.exists() {
                                if fix {
                                    match std::fs::remove_file(&path) {
                                        Ok(()) => {
                                            fixed.push(format!(
                                                "Removed broken symlink: {vm_name} → {}",
                                                target.display()
                                            ));
                                        }
                                        Err(e) => {
                                            issues.push(format!(
                                                "Broken symlink: {vm_name} → {} (failed to remove: {e})",
                                                target.display()
                                            ));
                                        }
                                    }
                                } else {
                                    issues.push(format!(
                                        "Broken symlink: {vm_name} → {} (target missing)",
                                        target.display()
                                    ));
                                }
                            } else {
                                // Check if target is a known jig data dir
                                let jig_name = target
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("");
                                if !data_names.contains(jig_name) {
                                    issues.push(format!(
                                        "Symlink {vm_name} points to non-jig directory: {}",
                                        target.display()
                                    ));
                                }

                                // Check VM unit state
                                match config.vm_manager().state(vm_name) {
                                    Ok(crate::exec::VmState::Active) => {} // fine
                                    Ok(crate::exec::VmState::Failed) => {
                                        issues.push(format!(
                                            "VM {vm_name} is in failed state (symlink exists)"
                                        ));
                                    }
                                    Ok(crate::exec::VmState::Inactive) => {
                                        issues.push(format!(
                                            "VM {vm_name} not running but symlink exists (stale attachment)"
                                        ));
                                    }
                                    Err(_) => {
                                        // Can't check — might be on a system without systemctl
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            issues.push(format!(
                                "Cannot read symlink {vm_name}: {e}"
                            ));
                        }
                    }
                }
            }
        }
    }

    // 6. Check for stale intent logs
    match crate::intent::check_stale_intents(&config.root) {
        Ok(stale) => {
            for (path, intent) in &stale {
                if fix {
                    match crate::intent::recover(&config.root, config, path, intent) {
                        Ok(()) => {
                            fixed.push(format!(
                                "Recovered stale intent (PID {}): {:?}",
                                intent.pid, intent.operation
                            ));
                        }
                        Err(e) => {
                            issues.push(format!(
                                "Stale intent log {} (PID {}, recovery failed: {e}): {:?}",
                                path.display(),
                                intent.pid,
                                intent.operation
                            ));
                        }
                    }
                } else {
                    issues.push(format!(
                        "Stale intent log {} (PID {} no longer running): {:?}",
                        path.display(),
                        intent.pid,
                        intent.operation
                    ));
                }
            }
        }
        Err(e) => {
            issues.push(format!("Cannot read intent logs: {e}"));
        }
    }

    // 7. Check lock file permissions
    let mut lock_paths = Vec::new();
    // Global lock
    let global_lock = config.root.join(".lock");
    if global_lock.exists() {
        lock_paths.push(global_lock);
    }
    // Per-jig locks in meta/
    if meta_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&meta_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("lock") {
                    lock_paths.push(path);
                }
            }
        }
    }
    for lock_path in &lock_paths {
        let writable = std::fs::OpenOptions::new()
            .write(true)
            .open(lock_path)
            .is_ok();
        if !writable {
            let display = lock_path
                .strip_prefix(&config.root)
                .unwrap_or(lock_path)
                .display();
            if fix {
                match std::fs::remove_file(lock_path) {
                    Ok(()) => {
                        fixed.push(format!(
                            "Removed lock file with wrong permissions: {display}"
                        ));
                    }
                    Err(e) => {
                        issues.push(format!(
                            "Lock file with wrong permissions: {display} (failed to remove: {e})"
                        ));
                    }
                }
            } else {
                issues.push(format!(
                    "Lock file with wrong permissions: {display} (not writable by current user)"
                ));
            }
        }
    }

    let output = DoctorOutput { issues, fixed };
    output.print(format);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::OutputFormat;
    use crate::commands::helpers;
    use crate::types::{JigInfo, JigMeta, JigPaths, JigState, RepoSpec, CURRENT_SCHEMA};
    use chrono::Utc;
    use tempfile::TempDir;

    fn setup_jig(root: &std::path::Path, name: &str) {
        let paths = JigPaths::new(root, name);
        paths.create_dirs().unwrap();
        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: name.to_string(),
                description: None,
                state: JigState::Active,
                created: Utc::now(),
                last_active: Some(Utc::now()),
                last_merged: None,
            },
            repos: vec![RepoSpec {
                name: "repo".to_string(),
                source: "/tmp/repo".to_string(),
                writable: true,
            }],
        };
        helpers::write_meta(root, name, &meta).unwrap();
    }

    #[test]
    fn test_doctor_healthy_state() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        let config = Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };

        setup_jig(&root, "healthy");

        // Doctor should report no issues
        run(&config, false, &OutputFormat::Human).unwrap();
    }

    #[test]
    fn test_doctor_detects_orphaned_data() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data/orphan")).unwrap();

        let config = Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };

        // We can't easily capture output from run(), but we can test the
        // fix behavior by checking filesystem state after doctor --fix
        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(!root.join("data/orphan").exists());
        assert!(root.join(".trash/orphan").exists());
    }

    #[test]
    fn test_doctor_detects_orphaned_meta() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        // Write valid meta without corresponding data dir
        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: "ghost".to_string(),
                description: None,
                state: JigState::Active,
                created: Utc::now(),
                last_active: None,
                last_merged: None,
            },
            repos: vec![],
        };
        let content = toml::to_string(&meta).unwrap();
        std::fs::write(root.join("meta/ghost.toml"), &content).unwrap();

        let config = Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };

        // Fix should remove orphaned meta
        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(!root.join("meta/ghost.toml").exists());
    }

    #[test]
    fn test_doctor_detects_broken_symlink() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(&mount).unwrap();

        // Create a broken symlink
        std::os::unix::fs::symlink(
            root.join("data/nonexistent"),
            mount.join("vm-broken"),
        )
        .unwrap();

        let config = Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };

        // Fix should remove broken symlink
        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(!mount.join("vm-broken").exists());
    }

    #[test]
    fn test_doctor_detects_bad_lock_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        // Create a lock file with restrictive permissions
        let lock_path = root.join("meta/test.lock");
        std::fs::write(&lock_path, "").unwrap();
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o000)).unwrap();

        let config = Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };

        // Without fix: should detect the issue (run succeeds but reports issues)
        run(&config, false, &OutputFormat::Human).unwrap();
        assert!(lock_path.exists(), "lock file should still exist without --fix");

        // With fix: should delete the lock file
        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(!lock_path.exists(), "lock file should be removed with --fix");
    }

    #[test]
    fn test_doctor_detects_stale_intent() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        // Write a stale intent with a dead PID
        let intent = crate::intent::IntentLog {
            operation: crate::intent::Operation::Create {
                jig: "crashed".to_string(),
            },
            started: Utc::now(),
            pid: 999999999,
        };
        crate::intent::write_intent(&root, &intent).unwrap();

        let config = Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };

        // Fix should recover the stale intent
        run(&config, true, &OutputFormat::Human).unwrap();

        // Intent should be cleaned up
        let stale = crate::intent::check_stale_intents(&root).unwrap();
        assert!(stale.is_empty());
    }
}
