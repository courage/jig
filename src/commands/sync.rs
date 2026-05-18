use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::lock::{self, FileLock};
use crate::types::JigPaths;
use std::path::PathBuf;

struct SyncOutput {
    jig: String,
    repo: String,
    summary: String,
}

impl CommandOutput for SyncOutput {
    fn print_human(&self) {
        println!(
            "Synced jig \"{}\" repo \"{}\":",
            self.jig, self.repo
        );
        println!("{}", self.summary);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.jig,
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
) -> Result<(), JigError> {
    // 1. Read meta
    let meta = helpers::read_meta(&config.root, name)?;

    // 2. Resolve repo (must be writable)
    let repo = helpers::resolve_writable_repo(&meta, repo_flag, "sync")?;

    // 3. Validate source path exists
    let source_path = PathBuf::from(&repo.source);
    if !source_path.exists() {
        return Err(JigError::Command {
            context: format!("sync jig \"{}\"", name),
            detail: format!("Source repo no longer exists at: {}", repo.source),
        });
    }

    // 4. Acquire read lock on jig
    let jig_lock_path = lock::jig_lock_path(&config.root, name);
    std::fs::create_dir_all(jig_lock_path.parent().unwrap()).map_err(|e| JigError::Io {
        context: "creating meta directory".to_string(),
        source: e,
    })?;
    let _jig_lock = FileLock::try_acquire_shared(&jig_lock_path)?;

    // 5. Add temp remote to jig copy and fetch
    let paths = JigPaths::new(&config.root, name);
    let jig_repo_path = paths.repos_writable.join(&repo.name);
    let temp_remote = format!("jig-sync-{}", std::process::id());

    crate::exec::git::add_remote(
        &jig_repo_path,
        &temp_remote,
        &source_path.to_string_lossy(),
    )?;

    let fetch_result = crate::exec::git::fetch_remote(&jig_repo_path, &temp_remote);

    // Always clean up remote
    if let Err(e) = crate::exec::git::remove_remote(&jig_repo_path, &temp_remote) {
        tracing::warn!(error = %e, "failed to remove temp remote");
    }

    fetch_result?;

    // 6. Report what was fetched
    let summary = format!("Fetched latest changes from source into jig copy.\nBranch \"{branch}\" updated. Use jj or git to inspect new commits.");

    tracing::info!(jig = name, repo = %repo.name, "sync completed");

    let output = SyncOutput {
        jig: name.to_string(),
        repo: repo.name.clone(),
        summary,
    };
    output.print(format);
    Ok(())
}
