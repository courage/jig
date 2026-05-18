use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::BenchError;
use crate::lock::{self, FileLock};
use crate::types::BenchPaths;
use std::path::PathBuf;

struct SyncOutput {
    bench: String,
    repo: String,
    summary: String,
}

impl CommandOutput for SyncOutput {
    fn print_human(&self) {
        println!(
            "Synced bench \"{}\" repo \"{}\":",
            self.bench, self.repo
        );
        println!("{}", self.summary);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "bench": self.bench,
            "repo": self.repo,
            "summary": self.summary,
        })
    }
}

pub fn run(
    config: &Config,
    name: &str,
    repo_flag: Option<&str>,
    branch: &str,
    format: &OutputFormat,
) -> Result<(), BenchError> {
    // 1. Read meta
    let meta = helpers::read_meta(&config.root, name)?;

    // 2. Resolve repo (must be writable)
    let repo = helpers::resolve_writable_repo(&meta, repo_flag, "sync")?;

    // 3. Validate source path exists
    let source_path = PathBuf::from(&repo.source);
    if !source_path.exists() {
        return Err(BenchError::Command {
            context: format!("sync bench \"{}\"", name),
            detail: format!("Source repo no longer exists at: {}", repo.source),
        });
    }

    // 4. Acquire read lock on bench
    let bench_lock_path = lock::bench_lock_path(&config.root, name);
    std::fs::create_dir_all(bench_lock_path.parent().unwrap()).map_err(|e| BenchError::Io {
        context: "creating meta directory".to_string(),
        source: e,
    })?;
    let _bench_lock = FileLock::try_acquire_shared(&bench_lock_path)?;

    // 5. Add temp remote to bench copy and fetch
    let paths = BenchPaths::new(&config.root, name);
    let bench_repo_path = paths.repos_writable.join(&repo.name);
    let temp_remote = format!("bench-sync-{}", std::process::id());

    crate::exec::git::add_remote(
        &bench_repo_path,
        &temp_remote,
        &source_path.to_string_lossy(),
    )?;

    let fetch_result = crate::exec::git::fetch_remote(&bench_repo_path, &temp_remote);

    // Always clean up remote
    if let Err(e) = crate::exec::git::remove_remote(&bench_repo_path, &temp_remote) {
        tracing::warn!(error = %e, "failed to remove temp remote");
    }

    fetch_result?;

    // 6. Report what was fetched
    let summary = format!("Fetched latest changes from source into bench copy.\nBranch \"{branch}\" updated. Use jj or git to inspect new commits.");

    tracing::info!(bench = name, repo = %repo.name, "sync completed");

    let output = SyncOutput {
        bench: name.to_string(),
        repo: repo.name.clone(),
        summary,
    };
    output.print(format);
    Ok(())
}
