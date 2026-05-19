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

    // Fetch, then update the local branch ref before removing the remote.
    // The remote tracking refs (refs/remotes/<temp>/...) are deleted when the
    // remote is removed, so we must resolve and persist the branch first.
    let update_result = crate::exec::git::fetch_remote(&jig_repo_path, &temp_remote)
        .and_then(|()| {
            let remote_ref = format!("{temp_remote}/{branch}");
            let fetched_oid = crate::exec::git::rev_parse(&jig_repo_path, &remote_ref)
                .or_else(|_| crate::exec::git::rev_parse(&jig_repo_path, "FETCH_HEAD"))?;

            // Step 5 (DESIGN.md): update local branch to match source
            let local_ref = format!("refs/heads/{branch}");
            crate::exec::git::update_ref(&jig_repo_path, &local_ref, &fetched_oid)?;

            Ok(fetched_oid)
        });

    // Always clean up remote
    if let Err(e) = crate::exec::git::remove_remote(&jig_repo_path, &temp_remote) {
        tracing::warn!(error = %e, "failed to remove temp remote");
    }

    let fetched_oid = update_result?;

    // If this is a jj-colocated repo, import the updated git refs so jj
    // sees the new commits immediately (without waiting for the next jj op).
    crate::exec::jj::git_import(&jig_repo_path)?;

    // 6. Report what was fetched
    let summary = format!(
        "Fetched latest changes from source into jig copy.\n\
         Branch \"{branch}\" updated to {}. Use jj or git to inspect new commits.",
        &fetched_oid[..12.min(fetched_oid.len())]
    );

    tracing::info!(jig = name, repo = %repo.name, "sync completed");

    let output = SyncOutput {
        jig: name.to_string(),
        repo: repo.name.clone(),
        summary,
    };
    output.print(format);
    Ok(())
}
