use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::BenchError;
use crate::exec::VmManager;
use crate::intent::{DetachPhase, IntentLog, Operation};
use crate::lock::{self, FileLock};
use crate::types::BenchPaths;
use chrono::Utc;

struct DetachOutput {
    bench: String,
    vm: String,
}

impl CommandOutput for DetachOutput {
    fn print_human(&self) {
        println!("Detached VM \"{}\" from bench \"{}\"", self.vm, self.bench);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "bench": self.bench,
            "vm": self.vm,
            "detached": true,
        })
    }
}

pub fn run(
    config: &Config,
    bench_name: &str,
    vm_flag: Option<&str>,
    format: &OutputFormat,
) -> Result<(), BenchError> {
    run_with_vm_manager(config, bench_name, vm_flag, &crate::exec::SystemdVmManager, format)
}

pub fn run_with_vm_manager(
    config: &Config,
    bench_name: &str,
    vm_flag: Option<&str>,
    vm_mgr: &dyn VmManager,
    format: &OutputFormat,
) -> Result<(), BenchError> {
    // 1. Acquire global lock
    let global_lock_path = lock::global_lock_path(&config.root);
    std::fs::create_dir_all(&config.root).map_err(|e| BenchError::Io {
        context: "creating root directory".to_string(),
        source: e,
    })?;
    let _global_lock = FileLock::try_acquire(&global_lock_path)?;

    // 2. Validate bench exists
    let _meta = helpers::read_meta(&config.root, bench_name)?;

    // 3. Resolve which VM
    let vm_name = if let Some(vm) = vm_flag {
        vm.to_string()
    } else {
        helpers::find_vm_for_bench(config, bench_name)?.ok_or_else(|| {
            BenchError::NoVmAttached {
                name: bench_name.to_string(),
            }
        })?
    };

    // 4. Acquire per-bench lock
    let bench_lock_path = lock::bench_lock_path(&config.root, bench_name);
    let _bench_lock = FileLock::try_acquire(&bench_lock_path)?;

    // 5. Write intent log
    let intent_path = crate::intent::write_intent(
        &config.root,
        &IntentLog {
            operation: Operation::Detach {
                bench: bench_name.to_string(),
                vm: vm_name.clone(),
                phase: DetachPhase::VmStopped,
            },
            started: Utc::now(),
            pid: std::process::id(),
        },
    )?;

    // 6. Stop VM
    vm_mgr.stop(&vm_name)?;

    // 7. Remove symlink (validate target matches expected bench data dir first)
    let link_path = config.mount_dir.join(&vm_name);
    if link_path.is_symlink() {
        let expected_target = BenchPaths::new(&config.root, bench_name).data_dir;
        match std::fs::read_link(&link_path) {
            Ok(actual_target) if actual_target == expected_target => {
                std::fs::remove_file(&link_path).map_err(|e| BenchError::Io {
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
                std::fs::remove_file(&link_path).map_err(|e| BenchError::Io {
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

    tracing::info!(bench = bench_name, vm = %vm_name, "VM detached from bench");

    let output = DetachOutput {
        bench: bench_name.to_string(),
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
    use crate::types::{BenchInfo, BenchMeta, BenchPaths, BenchState, RepoSpec, CURRENT_SCHEMA};
    use chrono::Utc;
    use tempfile::TempDir;

    fn setup_attached_bench(
        root: &std::path::Path,
        mount: &std::path::Path,
        bench_name: &str,
        vm_name: &str,
    ) {
        let paths = BenchPaths::new(root, bench_name);
        paths.create_dirs().unwrap();
        let meta = BenchMeta {
            schema: CURRENT_SCHEMA,
            bench: BenchInfo {
                name: bench_name.to_string(),
                description: None,
                state: BenchState::Active,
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
        helpers::write_meta(root, bench_name, &meta).unwrap();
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
        };
        setup_attached_bench(&root, &mount, "test-bench", "vm-1");

        let vm_mgr = TestVmManager::new();
        run_with_vm_manager(&config, "test-bench", None, &vm_mgr, &OutputFormat::Human).unwrap();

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
        };

        // Create bench without attachment
        let paths = BenchPaths::new(&root, "lonely");
        paths.create_dirs().unwrap();
        let meta = BenchMeta {
            schema: CURRENT_SCHEMA,
            bench: BenchInfo {
                name: "lonely".to_string(),
                description: None,
                state: BenchState::Active,
                created: Utc::now(),
                last_active: None,
                last_merged: None,
            },
            repos: vec![],
        };
        helpers::write_meta(&root, "lonely", &meta).unwrap();

        let vm_mgr = TestVmManager::new();
        match run_with_vm_manager(&config, "lonely", None, &vm_mgr, &OutputFormat::Human) {
            Err(BenchError::NoVmAttached { name }) => {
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
        };
        setup_attached_bench(&root, &mount, "test-bench", "vm-1");

        let vm_mgr = TestVmManager::new();
        run_with_vm_manager(
            &config,
            "test-bench",
            Some("vm-1"),
            &vm_mgr,
            &OutputFormat::Human,
        )
        .unwrap();

        assert!(!mount.join("vm-1").exists());
    }
}
