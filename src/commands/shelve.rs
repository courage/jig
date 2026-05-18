use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::lock::{self, FileLock};
use crate::types::{JigPaths, JigState};

struct ShelveOutput {
    name: String,
}

impl CommandOutput for ShelveOutput {
    fn print_human(&self) {
        println!("Shelved jig \"{}\"", self.name);
        println!("  Ephemeral data cleared. Repos and artifacts preserved.");
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.name,
            "state": "shelved",
        })
    }
}

pub fn run(config: &Config, name: &str, format: &OutputFormat) -> Result<(), JigError> {
    // 1. Acquire global lock (reads mount_dir symlinks), then per-jig lock.
    //    Order: global → per-jig, matching attach/detach to prevent deadlocks.
    let global_lock_path = lock::global_lock_path(&config.root);
    std::fs::create_dir_all(&config.root).map_err(|e| JigError::Io {
        context: "creating root directory".to_string(),
        source: e,
    })?;
    let _global_lock = FileLock::try_acquire(&global_lock_path)?;

    let lock_path = lock::jig_lock_path(&config.root, name);
    std::fs::create_dir_all(lock_path.parent().unwrap()).map_err(|e| JigError::Io {
        context: "creating meta directory".to_string(),
        source: e,
    })?;
    let _lock = FileLock::try_acquire(&lock_path)?;

    // 2. Read meta, verify state
    let mut meta = helpers::read_meta(&config.root, name)?;
    if meta.jig.state == JigState::Shelved {
        return Err(JigError::Command {
            context: format!("shelving jig \"{}\"", name),
            detail: "Jig is already shelved".to_string(),
        });
    }

    // 3. Check no VM attached
    if let Some(vm) = helpers::find_vm_for_jig(config, name)? {
        return Err(JigError::VmAttached {
            name: name.to_string(),
            vm,
        });
    }

    // 4. Clear ephemeral data
    let paths = JigPaths::new(&config.root, name);
    crate::fs::clear_directory(&paths.ephemeral)?;

    // 5. Update state
    meta.jig.state = JigState::Shelved;
    helpers::write_meta(&config.root, name, &meta)?;

    tracing::info!(jig = name, "jig shelved");

    let output = ShelveOutput {
        name: name.to_string(),
    };
    output.print(format);
    Ok(())
}
