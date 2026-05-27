use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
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
    // Acquire the single global lock for the whole operation.
    helpers::with_global_lock(config, || {
        sync_locked(config, name, repo_flag, branch, format)
    })
}

fn sync_locked(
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

    // 4. Add temp remote to jig copy, fetch, and update branch
    let paths = JigPaths::new(&config.root, name);
    let jig_repo_path = paths.repos_writable.join(&repo.name);

    let fetched_oid = helpers::with_temp_remote(
        &jig_repo_path,
        &source_path.to_string_lossy(),
        "jig-sync",
        |remote| {
            crate::exec::git::fetch_remote(&jig_repo_path, remote)?;

            // Resolve the source's <branch> exactly (`<remote>/<branch>`), not
            // `FETCH_HEAD`. If it does not resolve, the source has no such
            // branch — e.g. an empty source whose `<branch>` is still unborn,
            // or a typo'd --branch — so there is nothing to pull. Returning
            // `None` lets the caller report a clean no-op rather than crashing
            // on a `FETCH_HEAD` that an empty fetch never wrote.
            let remote_ref = format!("{remote}/{branch}");
            let Ok(fetched_oid) = crate::exec::git::rev_parse(&jig_repo_path, &remote_ref) else {
                return Ok(None);
            };

            // Update local branch to match source
            let local_ref = format!("refs/heads/{branch}");
            crate::exec::git::update_ref(&jig_repo_path, &local_ref, &fetched_oid)?;

            Ok(Some(fetched_oid))
        },
    )?;

    // Source has no <branch> to sync: nothing was fetched, no ref was touched.
    // Report it as a successful no-op (an empty upstream is not a failure).
    let Some(fetched_oid) = fetched_oid else {
        tracing::info!(
            jig = name,
            repo = %repo.name,
            branch,
            "sync no-op: source has no such branch"
        );
        let output = SyncOutput {
            jig: name.to_string(),
            repo: repo.name.clone(),
            summary: format!(
                "Source repo has no branch \"{branch}\" yet (it may be empty). Nothing to sync."
            ),
        };
        output.print(format);
        return Ok(());
    };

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
