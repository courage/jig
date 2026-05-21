use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::exec::VmManager;
use crate::intent::{AttachPhase, IntentLog, Operation};
use crate::lock::{self, FileLock};
use crate::types::{JigPaths, JigState};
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
    run_with_vm_manager(config, jig_name, vm_name, &crate::exec::SystemdVmManager, format)
}

pub fn run_with_vm_manager(
    config: &Config,
    jig_name: &str,
    vm_name: &str,
    vm_mgr: &dyn VmManager,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // 1. Acquire global lock
    std::fs::create_dir_all(&config.root).map_err(|e| JigError::Io {
        context: "creating root directory".to_string(),
        source: e,
    })?;
    let global_lock_path = lock::global_lock_path(&config.root);
    let _global_lock = FileLock::try_acquire(&global_lock_path)?;

    // 2. Acquire per-jig lock
    let jig_lock_path = lock::jig_lock_path(&config.root, jig_name);
    std::fs::create_dir_all(jig_lock_path.parent().unwrap()).map_err(|e| JigError::Io {
        context: "creating meta directory".to_string(),
        source: e,
    })?;
    let _jig_lock = FileLock::try_acquire(&jig_lock_path)?;

    // 3. Read meta. If shelved, activate.
    let mut meta = helpers::read_meta(&config.root, jig_name)?;
    if meta.jig.state == JigState::Shelved {
        meta.jig.state = JigState::Active;
        meta.jig.last_active = Some(Utc::now());
        helpers::write_meta(&config.root, jig_name, &meta)?;
        tracing::info!(jig = jig_name, "activated shelved jig for attachment");
    }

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

    // 6. Write intent log
    let intent_path = crate::intent::write_intent(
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

    // 9. Clear ephemeral contents
    crate::fs::clear_directory(&paths.ephemeral)?;
    crate::check_interrupted()?;

    // 10. Start VM
    if let Err(e) = vm_mgr.start(vm_name) {
        // Cleanup: remove symlink
        let _ = std::fs::remove_file(&link_path);
        crate::intent::clear_intent(&intent_path)?;
        return Err(e);
    }

    // 11. Clear intent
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
    use chrono::Utc;
    use tempfile::TempDir;

    /// Set up a jig on disk that attach can operate on.
    fn setup_jig(root: &std::path::Path, name: &str, state: JigState) {
        let paths = JigPaths::new(root, name);
        paths.create_dirs().unwrap();
        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: name.to_string(),
                description: None,
                state,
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
    fn test_attach_creates_symlink_and_starts_vm() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&root).unwrap();

        let config = crate::config::Config {
            root: root.clone(),
            mount_dir: mount.clone(),
        };
        setup_jig(&root, "test-jig", JigState::Active);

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
    fn test_attach_activates_shelved_jig() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&root).unwrap();

        let config = crate::config::Config {
            root: root.clone(),
            mount_dir: mount.clone(),
        };
        setup_jig(&root, "shelved-jig", JigState::Shelved);

        let vm_mgr = TestVmManager::new();
        run_with_vm_manager(
            &config,
            "shelved-jig",
            "vm-1",
            &vm_mgr,
            &OutputFormat::Human,
        )
        .unwrap();

        // Verify state changed to Active
        let meta = helpers::read_meta(&root, "shelved-jig").unwrap();
        assert_eq!(meta.jig.state, JigState::Active);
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
        };

        setup_jig(&root, "jig-a", JigState::Active);
        setup_jig(&root, "jig-b", JigState::Active);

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
        };
        setup_jig(&root, "fail-jig", JigState::Active);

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
