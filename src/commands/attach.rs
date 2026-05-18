use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::BenchError;
use crate::exec::VmManager;
use crate::intent::{AttachPhase, IntentLog, Operation};
use crate::lock::{self, FileLock};
use crate::types::{BenchPaths, BenchState};
use chrono::Utc;

struct AttachOutput {
    bench: String,
    vm: String,
}

impl CommandOutput for AttachOutput {
    fn print_human(&self) {
        println!("Attached VM \"{}\" to bench \"{}\"", self.vm, self.bench);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "bench": self.bench,
            "vm": self.vm,
            "attached": true,
        })
    }
}

pub fn run(
    config: &Config,
    bench_name: &str,
    vm_name: &str,
    format: &OutputFormat,
) -> Result<(), BenchError> {
    run_with_vm_manager(config, bench_name, vm_name, &crate::exec::SystemdVmManager, format)
}

pub fn run_with_vm_manager(
    config: &Config,
    bench_name: &str,
    vm_name: &str,
    vm_mgr: &dyn VmManager,
    format: &OutputFormat,
) -> Result<(), BenchError> {
    // 1. Acquire global lock
    std::fs::create_dir_all(&config.root).map_err(|e| BenchError::Io {
        context: "creating root directory".to_string(),
        source: e,
    })?;
    let global_lock_path = lock::global_lock_path(&config.root);
    let _global_lock = FileLock::try_acquire(&global_lock_path)?;

    // 2. Acquire per-bench lock
    let bench_lock_path = lock::bench_lock_path(&config.root, bench_name);
    std::fs::create_dir_all(bench_lock_path.parent().unwrap()).map_err(|e| BenchError::Io {
        context: "creating meta directory".to_string(),
        source: e,
    })?;
    let _bench_lock = FileLock::try_acquire(&bench_lock_path)?;

    // 3. Read meta. If shelved, activate.
    let mut meta = helpers::read_meta(&config.root, bench_name)?;
    if meta.bench.state == BenchState::Shelved {
        meta.bench.state = BenchState::Active;
        meta.bench.last_active = Some(Utc::now());
        helpers::write_meta(&config.root, bench_name, &meta)?;
        tracing::info!(bench = bench_name, "activated shelved bench for attachment");
    }

    // 4. Check VM not attached to another bench
    if let Some(existing_bench) = helpers::find_bench_for_vm(config, vm_name)? {
        if existing_bench != bench_name {
            return Err(BenchError::VmAlreadyAttached {
                vm: vm_name.to_string(),
                bench: existing_bench,
            });
        }
    }

    // 5. Check bench not already attached to another VM
    if let Some(existing_vm) = helpers::find_vm_for_bench(config, bench_name)? {
        if existing_vm != vm_name {
            return Err(BenchError::BenchAlreadyHasVm {
                name: bench_name.to_string(),
                vm: existing_vm,
            });
        }
    }

    // 6. Write intent log
    let intent_path = crate::intent::write_intent(
        &config.root,
        &IntentLog {
            operation: Operation::Attach {
                bench: bench_name.to_string(),
                vm: vm_name.to_string(),
                phase: AttachPhase::SymlinkUpdated,
            },
            started: Utc::now(),
            pid: std::process::id(),
        },
    )?;

    // 7. Stop VM (idempotent if already stopped)
    let _ = vm_mgr.stop(vm_name);

    // 8. Create symlink
    let paths = BenchPaths::new(&config.root, bench_name);
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&config.mount_dir)
            .map_err(|e| BenchError::Io {
                context: format!("creating mount directory {}", config.mount_dir.display()),
                source: e,
            })?;
    }
    let link_path = config.mount_dir.join(vm_name);
    crate::fs::atomic_symlink(&paths.data_dir, &link_path)?;

    // 9. Clear ephemeral contents
    crate::fs::clear_directory(&paths.ephemeral)?;

    // 10. Start VM
    if let Err(e) = vm_mgr.start(vm_name) {
        // Cleanup: remove symlink
        let _ = std::fs::remove_file(&link_path);
        crate::intent::clear_intent(&intent_path)?;
        return Err(e);
    }

    // 11. Clear intent
    crate::intent::clear_intent(&intent_path)?;

    tracing::info!(bench = bench_name, vm = vm_name, "VM attached to bench");

    let output = AttachOutput {
        bench: bench_name.to_string(),
        vm: vm_name.to_string(),
    };
    output.print(format);
    Ok(())
}
