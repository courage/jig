use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::BenchError;
use crate::lock::{self, FileLock};
use crate::types::BenchPaths;
use chrono::Utc;
use std::path::PathBuf;

struct MergeOutput {
    bench: String,
    repo: String,
    dry_run: bool,
    summary: String,
}

impl CommandOutput for MergeOutput {
    fn print_human(&self) {
        if self.dry_run {
            println!("Dry run — merge from bench \"{}\" repo \"{}\":", self.bench, self.repo);
        } else {
            println!("Merged from bench \"{}\" repo \"{}\":", self.bench, self.repo);
        }
        println!("{}", self.summary);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "bench": self.bench,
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
) -> Result<(), BenchError> {
    // 1. Read meta
    let mut meta = helpers::read_meta(&config.root, name)?;

    // 2. Resolve repo
    let repo = helpers::resolve_writable_repo(&meta, repo_flag, "merge")?;

    // 3. Validate source path exists
    let source_path = PathBuf::from(&repo.source);
    if !source_path.exists() {
        return Err(BenchError::Command {
            context: format!("merge from bench \"{}\"", name),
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

    // 5. Acquire lock on source repo
    let source_lock_path = lock::source_repo_lock_path(&source_path);
    // Create .git dir if needed (source should have one)
    if let Some(parent) = source_lock_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| BenchError::Io {
            context: "creating source repo lock directory".to_string(),
            source: e,
        })?;
    }
    let _source_lock = FileLock::try_acquire(&source_lock_path)?;

    // 6. Set up temp remote in source repo
    let paths = BenchPaths::new(&config.root, name);
    let bench_repo_path = paths.repos_writable.join(&repo.name);
    let temp_remote = format!("bench-merge-{}-{}", name, std::process::id());

    crate::exec::git::add_remote(
        &source_path,
        &temp_remote,
        &bench_repo_path.to_string_lossy(),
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
        meta.bench.last_merged = Some(Utc::now());
        helpers::write_meta(&config.root, name, &meta)?;
    }

    tracing::info!(
        bench = name,
        repo = %repo.name,
        dry_run,
        "merge completed"
    );

    let output = MergeOutput {
        bench: name.to_string(),
        repo: repo.name.clone(),
        dry_run,
        summary,
    };
    output.print(format);
    Ok(())
}

fn do_merge(
    source_path: &PathBuf,
    temp_remote: &str,
    branch: &str,
    dry_run: bool,
) -> Result<String, BenchError> {
    // Fetch from bench copy into source repo
    crate::exec::git::fetch_remote(source_path, temp_remote)?;

    if dry_run {
        // Show what would be merged
        let range = format!("{branch}..{temp_remote}/HEAD");
        match crate::exec::git::log_oneline(source_path, &range) {
            Ok(log) if !log.trim().is_empty() => {
                Ok(format!("Commits to be merged:\n{log}"))
            }
            Ok(_) => Ok("No new commits to merge.".to_string()),
            Err(_) => {
                // Try FETCH_HEAD instead
                let range = format!("{branch}..FETCH_HEAD");
                match crate::exec::git::log_oneline(source_path, &range) {
                    Ok(log) if !log.trim().is_empty() => {
                        Ok(format!("Commits to be merged:\n{log}"))
                    }
                    _ => Ok("No new commits to merge (or unable to determine range).".to_string()),
                }
            }
        }
    } else {
        // Attempt rebase of fetched commits onto branch
        let result = crate::exec::run_unchecked(
            "git",
            &[
                "rebase",
                "--onto",
                branch,
                &format!("{branch}"),
                "FETCH_HEAD",
            ],
            Some(source_path),
        )?;

        if result.status.success() {
            let head = crate::exec::git::rev_parse(source_path, "HEAD")
                .unwrap_or_else(|_| "unknown".to_string());
            Ok(format!("Rebased onto {branch}. New HEAD: {head}"))
        } else {
            // Abort the rebase
            let _ = crate::exec::run_unchecked("git", &["rebase", "--abort"], Some(source_path));
            let stderr = String::from_utf8_lossy(&result.stderr);
            Err(BenchError::Command {
                context: "merge rebase".to_string(),
                detail: format!(
                    "Rebase failed (conflicts?). Aborted.\n{}",
                    stderr.trim()
                ),
            })
        }
    }
}
