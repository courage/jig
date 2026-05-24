use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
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
    workspace_flag: Option<&str>,
    branch: &str,
    dry_run: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Acquire the single global lock for the whole operation.
    helpers::with_global_lock(config, || {
        merge_locked(config, name, repo_flag, workspace_flag, branch, dry_run, format)
    })
}

fn merge_locked(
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

    // 4. Export jj bookmarks to git refs (no-op for pure-git repos)
    let paths = JigPaths::new(&config.root, name);
    let jig_repo_path = paths.repos_writable.join(&repo.name);

    if crate::exec::jj::git_export(&jig_repo_path)? {
        tracing::info!(jig = name, repo = %repo.name, "exported jj bookmarks to git");
    }

    // 5. Set up temp remote in source repo, run merge, clean up
    let summary = helpers::with_temp_remote(
        &source_path,
        &jig_repo_path.to_string_lossy(),
        &format!("jig-merge-{name}"),
        |remote| do_merge(name, &source_path, &jig_repo_path, remote, branch, dry_run),
    )?;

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
    jig_name: &str,
    source_path: &std::path::Path,
    jig_repo_path: &std::path::Path,
    temp_remote: &str,
    branch: &str,
    dry_run: bool,
) -> Result<String, JigError> {
    // Fetch from jig copy into source repo
    crate::exec::git::fetch_remote(source_path, temp_remote)?;

    // Resolve FETCH_HEAD (what we just fetched)
    let fetch_head = resolve_fetch_head(source_path, temp_remote)?;

    // Determine whether advancing `branch` to the fetched head is a
    // fast-forward (i.e. the current branch tip is an ancestor of the fetch).
    let is_ff = crate::exec::git::is_ancestor(source_path, branch, &fetch_head)?;

    if dry_run {
        // Dry run never modifies the source repo; it only reports what would
        // happen, distinguishing the fast-forward case from divergence.
        if is_ff {
            let range = format!("{branch}..{fetch_head}");
            match crate::exec::git::log_oneline(source_path, &range) {
                Ok(log) if !log.trim().is_empty() => {
                    Ok(format!("Would fast-forward {branch}. Commits to be merged:\n{log}"))
                }
                _ => Ok("No new commits to merge.".to_string()),
            }
        } else {
            Ok(format!(
                "Diverged — would not merge.\n\
                 {branch} has diverged from the jig copy and cannot be fast-forwarded."
            ))
        }
    } else if is_ff {
        // Fast-forward: just advance the branch ref (works for bare and non-bare repos)
        let refname = format!("refs/heads/{branch}");
        crate::exec::git::update_ref(source_path, &refname, &fetch_head)?;
        Ok(format!("Fast-forwarded {branch} to {}", &fetch_head[..12.min(fetch_head.len())]))
    } else {
        // Diverged history: jig merge is fast-forward-only, so we refuse and
        // hand the user the information needed to resolve it manually.
        Err(JigError::Command {
            context: format!("merge from jig \"{jig_name}\""),
            detail: format!(
                "Cannot fast-forward {branch}: history has diverged between the source \
                 repo and the jig copy.\n\
                 jig merge only fast-forwards; it will not rebase or create a merge commit.\n\
                 To resolve, either:\n  \
                 - run `jig sync {jig_name} [--repo <repo>]` to pull the source's commits \
                 into the jig, rebase inside the VM, then retry `jig merge`; or\n  \
                 - merge manually between the two repos:\n    \
                 jig copy:   {}\n    \
                 source repo: {}",
                jig_repo_path.display(),
                source_path.display(),
            ),
        })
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
