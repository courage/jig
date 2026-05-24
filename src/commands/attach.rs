use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::exec::VmManager;
use crate::intent::{AttachPhase, IntentLog, Operation};
use crate::types::JigPaths;
use chrono::Utc;

struct AttachOutput {
    jig: String,
    vm: String,
}

impl CommandOutput for AttachOutput {
    fn print_human(&self) {
        println!("Attached VM \"{}\" to jig \"{}\"", self.vm, self.jig);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.jig,
            "vm": self.vm,
            "attached": true,
        })
    }
}

pub fn run(
    config: &Config,
    jig_name: &str,
    vm_name: &str,
    format: &OutputFormat,
) -> Result<(), JigError> {
    run_with_vm_manager(config, jig_name, vm_name, &config.vm_manager(), format)
}

pub fn run_with_vm_manager(
    config: &Config,
    jig_name: &str,
    vm_name: &str,
    vm_mgr: &dyn VmManager,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Acquire the single global lock for the whole operation.
    helpers::with_global_lock(config, || {
        attach_locked(config, jig_name, vm_name, vm_mgr, format)
    })
}

fn attach_locked(
    config: &Config,
    jig_name: &str,
    vm_name: &str,
    vm_mgr: &dyn VmManager,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Read meta, verify jig exists.
    let _meta = helpers::read_meta(&config.root, jig_name)?;

    // 4. Check VM not attached to another jig
    if let Some(existing_jig) = helpers::find_jig_for_vm(config, vm_name)? {
        if existing_jig != jig_name {
            return Err(JigError::VmAlreadyAttached {
                vm: vm_name.to_string(),
                jig: existing_jig,
            });
        }
    }

    // 5. Check jig not already attached to another VM
    if let Some(existing_vm) = helpers::find_vm_for_jig(config, jig_name)? {
        if existing_vm != vm_name {
            return Err(JigError::JigAlreadyHasVm {
                name: jig_name.to_string(),
                vm: existing_vm,
            });
        }
    }

    // 6. Write intent log (SymlinkUpdated). Advanced to VmStarted below once the
    // symlink exists; the file is overwritten in place (keyed on jig + vm).
    crate::intent::write_intent(
        &config.root,
        &IntentLog {
            operation: Operation::Attach {
                jig: jig_name.to_string(),
                vm: vm_name.to_string(),
                phase: AttachPhase::SymlinkUpdated,
            },
            started: Utc::now(),
            pid: std::process::id(),
        },
    )?;

    // 7. Stop VM (idempotent if already stopped)
    let _ = vm_mgr.stop(vm_name);
    crate::check_interrupted()?;

    // 8. Create symlink
    let paths = JigPaths::new(&config.root, jig_name);
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&config.mount_dir)
            .map_err(|e| JigError::Io {
                context: format!("creating mount directory {}", config.mount_dir.display()),
                source: e,
            })?;
    }
    let link_path = config.mount_dir.join(vm_name);
    crate::fs::atomic_symlink(&paths.data_dir, &link_path)?;
    crate::fault::maybe_abort("after_symlink");

    // 8b. Advance the intent to VmStarted before starting the VM. `intent_filename`
    // keys on jig + vm (not phase), so this overwrites the same file in place. If
    // the process dies after `vm_mgr.start()` but before `clear_intent`, recovery
    // now reads VmStarted and stops the VM as well as removing the symlink —
    // without this, recovery would leave an orphaned, still-running VM pointed at
    // a vanished mount.
    let intent_path = crate::intent::write_intent(
        &config.root,
        &IntentLog {
            operation: Operation::Attach {
                jig: jig_name.to_string(),
                vm: vm_name.to_string(),
                phase: AttachPhase::VmStarted,
            },
            started: Utc::now(),
            pid: std::process::id(),
        },
    )?;

    // 9. Start VM
    if let Err(e) = vm_mgr.start(vm_name) {
        // Cleanup: remove symlink
        let _ = std::fs::remove_file(&link_path);
        crate::intent::clear_intent(&intent_path)?;
        return Err(e);
    }

    // Fault point: the VM is now running and the intent is VmStarted, but the
    // intent has not been cleared. This is exactly the window the phase fix
    // protects — recovery must stop the VM and remove the symlink.
    crate::fault::maybe_abort("after_vm_start");

    // 10. Clear intent
    crate::intent::clear_intent(&intent_path)?;

    tracing::info!(jig = jig_name, vm = vm_name, "VM attached to jig");

    let output = AttachOutput {
        jig: jig_name.to_string(),
        vm: vm_name.to_string(),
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
    use tempfile::TempDir;

    /// Set up a jig on disk that attach can operate on.
    fn setup_jig(root: &std::path::Path, name: &str) {
        let paths = JigPaths::new(root, name);
        paths.create_dirs().unwrap();
        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: name.to_string(),
                description: None,
                state: JigState::Active,
                created: chrono::Utc::now(),
                last_active: Some(chrono::Utc::now()),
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
    fn test_attach_creates_symlink_and_starts_vm() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&root).unwrap();

        let config = crate::config::Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };
        setup_jig(&root, "test-jig");

        let vm_mgr = TestVmManager::new();

        run_with_vm_manager(&config, "test-jig", "vm-1", &vm_mgr, &OutputFormat::Human)
            .unwrap();

        // Verify symlink created
        let link = mount.join("vm-1");
        assert!(link.is_symlink());
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            root.join("data/test-jig")
        );

        // Verify VM was stopped then started
        let calls = vm_mgr.calls.borrow();
        assert_eq!(calls[0], ("stop".to_string(), "vm-1".to_string()));
        assert_eq!(calls[1], ("start".to_string(), "vm-1".to_string()));

        // Verify intent cleared
        let stale = crate::intent::check_stale_intents(&root).unwrap();
        assert!(stale.is_empty());
    }

    #[test]
    fn test_attach_vm_already_attached_elsewhere() {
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

        setup_jig(&root, "jig-a");
        setup_jig(&root, "jig-b");

        // Simulate vm-1 already attached to jig-a
        std::os::unix::fs::symlink(root.join("data/jig-a"), mount.join("vm-1")).unwrap();

        let vm_mgr = TestVmManager::new();
        match run_with_vm_manager(&config, "jig-b", "vm-1", &vm_mgr, &OutputFormat::Human) {
            Err(JigError::VmAlreadyAttached { vm, jig }) => {
                assert_eq!(vm, "vm-1");
                assert_eq!(jig, "jig-a");
            }
            other => panic!("expected VmAlreadyAttached, got {:?}", other),
        }
    }

    #[test]
    fn test_attach_vm_start_failure_cleans_up_symlink() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&root).unwrap();

        let config = crate::config::Config {
            root: root.clone(),
            mount_dir: mount.clone(),
            vmm: Default::default(),
        };
        setup_jig(&root, "fail-jig");

        let vm_mgr = TestVmManager::new();
        *vm_mgr.fail_start.borrow_mut() = Some("vm-fail".to_string());

        let result = run_with_vm_manager(
            &config,
            "fail-jig",
            "vm-fail",
            &vm_mgr,
            &OutputFormat::Human,
        );
        assert!(result.is_err());

        // Symlink should have been cleaned up
        assert!(!mount.join("vm-fail").exists());

        // Intent should be cleared
        let stale = crate::intent::check_stale_intents(&root).unwrap();
        assert!(stale.is_empty());
    }
}
