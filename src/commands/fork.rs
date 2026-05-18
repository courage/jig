use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::BenchError;
use crate::fs::RollbackGuard;
use crate::lock::{self, FileLock};
use crate::types::{BenchPaths, BenchState};
use chrono::Utc;
use std::path::PathBuf;

struct ForkOutput {
    source: String,
    new_name: String,
    data_dir: PathBuf,
}

impl CommandOutput for ForkOutput {
    fn print_human(&self) {
        println!("Forked \"{}\" → \"{}\"", self.source, self.new_name);
        println!("  data: {}", self.data_dir.display());
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "source": self.source,
            "new_name": self.new_name,
            "data_dir": self.data_dir.to_string_lossy(),
        })
    }
}

pub fn run(
    config: &Config,
    existing: &str,
    new_name: &str,
    description: Option<&str>,
    format: &OutputFormat,
) -> Result<(), BenchError> {
    // 1. Validate existing bench exists
    let mut meta = helpers::read_meta(&config.root, existing)?;

    // 2. Validate new name doesn't exist
    let new_paths = BenchPaths::new(&config.root, new_name);
    if new_paths.meta_file.exists() || new_paths.data_dir.exists() {
        return Err(BenchError::BenchExists {
            name: new_name.to_string(),
        });
    }

    // 3. Acquire read lock on source
    let lock_path = lock::bench_lock_path(&config.root, existing);
    std::fs::create_dir_all(lock_path.parent().unwrap()).map_err(|e| BenchError::Io {
        context: "creating meta directory".to_string(),
        source: e,
    })?;
    let _source_lock = FileLock::try_acquire_shared(&lock_path)?;

    // 4. Reflink copy data directory
    let src_paths = BenchPaths::new(&config.root, existing);
    let mut guard = RollbackGuard::new(new_paths.data_dir.clone());

    tracing::info!(source = existing, dest = new_name, "forking bench data");
    crate::fs::reflink_copy(&src_paths.data_dir, &new_paths.data_dir)?;

    // 5. Update metadata for the fork
    let now = Utc::now();
    meta.bench.name = new_name.to_string();
    if let Some(desc) = description {
        meta.bench.description = Some(desc.to_string());
    }
    meta.bench.state = BenchState::Active;
    meta.bench.last_active = Some(now);
    meta.bench.last_merged = None;

    helpers::write_meta(&config.root, new_name, &meta)?;

    guard.disarm();
    tracing::info!(source = existing, new_name, "bench forked");

    let output = ForkOutput {
        source: existing.to_string(),
        new_name: new_name.to_string(),
        data_dir: new_paths.data_dir,
    };
    output.print(format);
    Ok(())
}
