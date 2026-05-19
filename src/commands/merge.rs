use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::lock::{self, FileLock};
use crate::types::JigPaths;
use chrono::Utc;
use std::path::PathBuf;

struct MergeOutput {
    jig: String,
    repo: String,
    dry_run: bool,
    summary: String,
}

impl CommandOutput for MergeOutput {
    fn print_human(&self) {
        if self.dry_run {
            println!("Dry run — merge from jig \"{}\" repo \"{}\":", self.jig, self.repo);
        } else {
            println!("Merged from jig \"{}\" repo \"{}\":", self.jig, self.repo);
        }
        println!("{}", self.summary);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.jig,
            "repo": self.repo,
            "dry_run": self.dry_run,
            "summary": self.summary,
        })
    }
}

pub fn run(
    config: &Config,
    name: &str,
    repo_flag: Option<&str>,
    _workspace_flag: Option<&str>,
    branch: &str,
    dry_run: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // 1. Read meta
    let mut meta = helpers::read_meta(&config.root, name)?;

    // 2. Resolve repo
    let repo = helpers::resolve_writable_repo(&meta, repo_flag, "merge")?;

    // 3. Validate source path exists
    let source_path = PathBuf::from(&repo.source);
    if !source_path.exists() {
        return Err(JigError::Command {
            context: format!("merge from jig \"{}\"", name),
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

    // 5. Acquire lock on source repo
    let source_lock_path = lock::source_repo_lock_path(&source_path);
    // Create .git dir if needed (source should have one)
    if let Some(parent) = source_lock_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| JigError::Io {
            context: "creating source repo lock directory".to_string(),
            source: e,
        })?;
    }
    let _source_lock = FileLock::try_acquire(&source_lock_path)?;

    // 6. Export jj bookmarks to git refs (no-op for pure-git repos)
    let paths = JigPaths::new(&config.root, name);
    let jig_repo_path = paths.repos_writable.join(&repo.name);

    if crate::exec::jj::git_export(&jig_repo_path)? {
        tracing::info!(jig = name, repo = %repo.name, "exported jj bookmarks to git");
    }

    // 7. Set up temp remote in source repo
    let temp_remote = format!("jig-merge-{}-{}", name, std::process::id());

    crate::exec::git::add_remote(
        &source_path,
        &temp_remote,
        &jig_repo_path.to_string_lossy(),
    )?;

    // Ensure we clean up the remote even on error
    let result = do_merge(
        &source_path,
        &temp_remote,
        branch,
        dry_run,
    );

    // Always remove temp remote
    if let Err(e) = crate::exec::git::remove_remote(&source_path, &temp_remote) {
        tracing::warn!(error = %e, "failed to remove temp remote");
    }

    let summary = result?;

    // Update metadata
    if !dry_run {
        meta.jig.last_merged = Some(Utc::now());
        helpers::write_meta(&config.root, name, &meta)?;
    }

    tracing::info!(
        jig = name,
        repo = %repo.name,
        dry_run,
        "merge completed"
    );

    let output = MergeOutput {
        jig: name.to_string(),
        repo: repo.name.clone(),
        dry_run,
        summary,
    };
    output.print(format);
    Ok(())
}

fn do_merge(
    source_path: &std::path::Path,
    temp_remote: &str,
    branch: &str,
    dry_run: bool,
) -> Result<String, JigError> {
    // Fetch from jig copy into source repo
    crate::exec::git::fetch_remote(source_path, temp_remote)?;

    // Resolve FETCH_HEAD (what we just fetched)
    let fetch_head = resolve_fetch_head(source_path, temp_remote)?;

    if dry_run {
        let range = format!("{branch}..{fetch_head}");
        match crate::exec::git::log_oneline(source_path, &range) {
            Ok(log) if !log.trim().is_empty() => {
                Ok(format!("Commits to be merged:\n{log}"))
            }
            _ => Ok("No new commits to merge.".to_string()),
        }
    } else {
        let is_ff = crate::exec::git::is_ancestor(source_path, branch, &fetch_head)?;

        if is_ff {
            // Fast-forward: just advance the branch ref (works for bare and non-bare repos)
            let refname = format!("refs/heads/{branch}");
            crate::exec::git::update_ref(source_path, &refname, &fetch_head)?;
            Ok(format!("Fast-forwarded {branch} to {}", &fetch_head[..12.min(fetch_head.len())]))
        } else {
            // Non-fast-forward: rebase requires a work tree
            let is_bare = crate::exec::git::is_bare(source_path)?;
            if is_bare {
                return Err(JigError::Command {
                    context: "merge rebase".to_string(),
                    detail: format!(
                        "History has diverged (not a fast-forward) and source repo is bare.\n\
                         To resolve: run `jig sync` to pull upstream changes into the jig, \
                         rebase inside the jig, then retry `jig merge`."
                    ),
                });
            }

            let result = crate::exec::run_unchecked(
                "git",
                &["rebase", "--onto", branch, branch, "FETCH_HEAD"],
                Some(source_path),
            )?;

            if result.status.success() {
                let head = crate::exec::git::rev_parse(source_path, "HEAD")
                    .unwrap_or_else(|_| "unknown".to_string());
                Ok(format!("Rebased onto {branch}. New HEAD: {head}"))
            } else {
                let _ = crate::exec::run_unchecked("git", &["rebase", "--abort"], Some(source_path));
                let stderr = String::from_utf8_lossy(&result.stderr);
                Err(JigError::Command {
                    context: "merge rebase".to_string(),
                    detail: format!(
                        "Rebase failed (conflicts?). Aborted.\n{}",
                        stderr.trim()
                    ),
                })
            }
        }
    }
}

/// Resolve the fetched HEAD, trying the remote tracking ref first, then FETCH_HEAD.
fn resolve_fetch_head(source_path: &std::path::Path, temp_remote: &str) -> Result<String, JigError> {
    let remote_head = format!("{temp_remote}/HEAD");
    crate::exec::git::rev_parse(source_path, &remote_head)
        .or_else(|_| crate::exec::git::rev_parse(source_path, "FETCH_HEAD"))
        .map_err(|_| JigError::Command {
            context: "merge".to_string(),
            detail: "Could not resolve fetched HEAD".to_string(),
        })
}
