use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::exec::VmManager;
use crate::intent::{DetachPhase, IntentLog, Operation};
use crate::lock::{self, FileLock};
use crate::types::JigPaths;
use chrono::Utc;

struct DetachOutput {
    jig: String,
    vm: String,
}

impl CommandOutput for DetachOutput {
    fn print_human(&self) {
        println!("Detached VM \"{}\" from jig \"{}\"", self.vm, self.jig);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.jig,
            "vm": self.vm,
            "detached": true,
        })
    }
}

pub fn run(
    config: &Config,
    jig_name: &str,
    vm_flag: Option<&str>,
    format: &OutputFormat,
) -> Result<(), JigError> {
    run_with_vm_manager(config, jig_name, vm_flag, &config.vm_manager(), format)
}

pub fn run_with_vm_manager(
    config: &Config,
    jig_name: &str,
    vm_flag: Option<&str>,
    vm_mgr: &dyn VmManager,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // 1. Acquire global lock
    let global_lock_path = lock::global_lock_path(&config.root);
    std::fs::create_dir_all(&config.root).map_err(|e| JigError::Io {
        context: "creating root directory".to_string(),
        source: e,
    })?;
    let _global_lock = FileLock::try_acquire(&global_lock_path)?;

    // 2. Validate jig exists
    let _meta = helpers::read_meta(&config.root, jig_name)?;

    // 3. Resolve which VM
    let vm_name = if let Some(vm) = vm_flag {
        vm.to_string()
    } else {
        helpers::find_vm_for_jig(config, jig_name)?.ok_or_else(|| {
            JigError::NoVmAttached {
                name: jig_name.to_string(),
            }
        })?
    };

    // 4. Acquire per-jig lock
    let jig_lock_path = lock::jig_lock_path(&config.root, jig_name);
    let _jig_lock = FileLock::try_acquire(&jig_lock_path)?;

    // 5. Write intent log
    let intent_path = crate::intent::write_intent(
        &config.root,
        &IntentLog {
            operation: Operation::Detach {
                jig: jig_name.to_string(),
                vm: vm_name.clone(),
                phase: DetachPhase::VmStopped,
            },
            started: Utc::now(),
            pid: std::process::id(),
        },
    )?;

    // 6. Stop VM
    vm_mgr.stop(&vm_name)?;
    crate::check_interrupted()?;

    // 7. Remove symlink (validate target matches expected jig data dir first)
    let link_path = config.mount_dir.join(&vm_name);
    if link_path.is_symlink() {
        let expected_target = JigPaths::new(&config.root, jig_name).data_dir;
        match std::fs::read_link(&link_path) {
            Ok(actual_target) if actual_target == expected_target => {
                std::fs::remove_file(&link_path).map_err(|e| JigError::Io {
                    context: format!("removing symlink {}", link_path.display()),
                    source: e,
                })?;
            }
            Ok(actual_target) => {
                tracing::warn!(
                    link = %link_path.display(),
                    expected = %expected_target.display(),
                    actual = %actual_target.display(),
                    "symlink target mismatch, removing anyway"
                );
                std::fs::remove_file(&link_path).map_err(|e| JigError::Io {
                    context: format!("removing symlink {}", link_path.display()),
                    source: e,
                })?;
            }
            Err(e) => {
                tracing::warn!(
                    link = %link_path.display(),
                    error = %e,
                    "cannot read symlink target, removing anyway"
                );
                let _ = std::fs::remove_file(&link_path);
            }
        }
    }

    // 8. Clear intent
    crate::intent::clear_intent(&intent_path)?;

    tracing::info!(jig = jig_name, vm = %vm_name, "VM detached from jig");

    let output = DetachOutput {
        jig: jig_name.to_string(),
        vm: vm_name,
    };
    output.print(format);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::OutputFormat;
    use crate::commands::helpers;
    use crate::exec::test_support::TestVmManager;
    use crate::types::{JigInfo, JigMeta, JigPaths, JigState, RepoSpec, CURRENT_SCHEMA};
    use chrono::Utc;
    use tempfile::TempDir;

    fn setup_attached_jig(
        root: &std::path::Path,
        mount: &std::path::Path,
        jig_name: &str,
        vm_name: &str,
    ) {
        let paths = JigPaths::new(root, jig_name);
        paths.create_dirs().unwrap();
        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: jig_name.to_string(),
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
        helpers::write_meta(root, jig_name, &meta).unwrap();
        std::fs::create_dir_all(mount).unwrap();
        std::os::unix::fs::symlink(paths.data_dir, mount.join(vm_name)).unwrap();
    }

    #[test]
    fn test_detach_removes_symlink_and_stops_vm() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&root).unwrap();

        let config = crate::config::Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };
        setup_attached_jig(&root, &mount, "test-jig", "vm-1");

        let vm_mgr = TestVmManager::new();
        run_with_vm_manager(&config, "test-jig", None, &vm_mgr, &OutputFormat::Human).unwrap();

        // Symlink removed
        assert!(!mount.join("vm-1").exists());

        // VM was stopped
        let calls = vm_mgr.calls.borrow();
        assert_eq!(calls[0], ("stop".to_string(), "vm-1".to_string()));

        // Intent cleared
        let stale = crate::intent::check_stale_intents(&root).unwrap();
        assert!(stale.is_empty());
    }

    #[test]
    fn test_detach_no_vm_attached_errors() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&mount).unwrap();

        let config = crate::config::Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };

        // Create jig without attachment
        let paths = JigPaths::new(&root, "lonely");
        paths.create_dirs().unwrap();
        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: "lonely".to_string(),
                description: None,
                state: JigState::Active,
                created: Utc::now(),
                last_active: None,
                last_merged: None,
            },
            repos: vec![],
        };
        helpers::write_meta(&root, "lonely", &meta).unwrap();

        let vm_mgr = TestVmManager::new();
        match run_with_vm_manager(&config, "lonely", None, &vm_mgr, &OutputFormat::Human) {
            Err(JigError::NoVmAttached { name }) => {
                assert_eq!(name, "lonely");
            }
            other => panic!("expected NoVmAttached, got {:?}", other),
        }
    }

    #[test]
    fn test_detach_with_explicit_vm_flag() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&root).unwrap();

        let config = crate::config::Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };
        setup_attached_jig(&root, &mount, "test-jig", "vm-1");

        let vm_mgr = TestVmManager::new();
        run_with_vm_manager(
            &config,
            "test-jig",
            Some("vm-1"),
            &vm_mgr,
            &OutputFormat::Human,
        )
        .unwrap();

        assert!(!mount.join("vm-1").exists());
    }
}
