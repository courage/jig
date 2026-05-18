use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::BenchError;
use crate::lock::{self, FileLock};
use crate::types::BenchPaths;
use chrono::Utc;

struct DestroyOutput {
    name: String,
}

impl CommandOutput for DestroyOutput {
    fn print_human(&self) {
        println!("Destroyed bench \"{}\"", self.name);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "bench": self.name,
            "destroyed": true,
        })
    }
}

pub fn run(
    config: &Config,
    name: &str,
    force: bool,
    format: &OutputFormat,
) -> Result<(), BenchError> {
    // 1. Acquire exclusive lock first (avoid TOCTOU: read-then-lock race)
    let lock_path = lock::bench_lock_path(&config.root, name);
    let _lock = FileLock::try_acquire(&lock_path)?;

    // 2. Validate bench exists (under lock)
    let _meta = helpers::read_meta(&config.root, name)?;

    // 3. Check no VM attached
    if let Some(vm) = helpers::find_vm_for_bench(config, name)? {
        return Err(BenchError::VmAttached {
            name: name.to_string(),
            vm,
        });
    }

    // 4. Check for unmerged workspaces (unless --force)
    if !force {
        let paths = BenchPaths::new(&config.root, name);
        if paths.workspaces.exists() {
            let entries: Vec<_> = std::fs::read_dir(&paths.workspaces)
                .map_err(|e| BenchError::Io {
                    context: "reading workspaces directory".to_string(),
                    source: e,
                })?
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect();

            if !entries.is_empty() {
                return Err(BenchError::UnmergedWorkspaces {
                    name: name.to_string(),
                    workspaces: entries.join(", "),
                });
            }
        }
    }

    // 5. Write intent
    let intent_path = crate::intent::write_intent(
        &config.root,
        &crate::intent::IntentLog {
            operation: crate::intent::Operation::Destroy {
                bench: name.to_string(),
            },
            started: Utc::now(),
            pid: std::process::id(),
        },
    )?;

    // 6. Remove data and metadata
    let paths = BenchPaths::new(&config.root, name);
    if paths.data_dir.exists() {
        std::fs::remove_dir_all(&paths.data_dir).map_err(|e| BenchError::Io {
            context: format!("removing data directory for bench \"{}\"", name),
            source: e,
        })?;
    }
    if paths.meta_file.exists() {
        std::fs::remove_file(&paths.meta_file).map_err(|e| BenchError::Io {
            context: format!("removing metadata for bench \"{}\"", name),
            source: e,
        })?;
    }

    // Clean up lock file
    let _ = std::fs::remove_file(&lock_path);

    crate::intent::clear_intent(&intent_path)?;
    tracing::info!(bench = name, "bench destroyed");

    let output = DestroyOutput {
        name: name.to_string(),
    };
    output.print(format);
    Ok(())
}
