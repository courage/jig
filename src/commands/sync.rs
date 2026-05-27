use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::types::{JigPaths, RepoSpec};
use std::path::PathBuf;

/// What happened to one repo during a sync.
enum RepoOutcome {
    /// Branch ref advanced from `old` (None if it did not exist before) to `new`.
    Updated { old: Option<String>, new: String },
    /// The source has no such branch (e.g. empty upstream): nothing to pull.
    NoOp,
}

struct RepoResult {
    name: String,
    writable: bool,
    outcome: RepoOutcome,
}

struct SyncOutput {
    jig: String,
    branch: String,
    dry_run: bool,
    results: Vec<RepoResult>,
}

fn short(oid: &str) -> &str {
    &oid[..12.min(oid.len())]
}

impl CommandOutput for SyncOutput {
    fn print_human(&self) {
        if self.dry_run {
            println!("Dry run — sync jig \"{}\":", self.jig);
        } else {
            println!("Synced jig \"{}\":", self.jig);
        }
        if self.results.is_empty() {
            println!("  (no repos to sync)");
            return;
        }
        let width = self
            .results
            .iter()
            .map(|r| r.name.len())
            .max()
            .unwrap_or(0);
        // "updated" vs "would update" — keep the verb column aligned.
        let verb = if self.dry_run { "would update" } else { "updated" };
        let verb_width = "would update".len();
        for r in &self.results {
            let mode = if r.writable { "rw" } else { "ro" };
            let detail = match &r.outcome {
                RepoOutcome::Updated { old, new } => {
                    let from = old.as_deref().map(short).unwrap_or("(new)");
                    format!("{verb:<verb_width$} {from} → {}", short(new))
                }
                RepoOutcome::NoOp => {
                    format!(
                        "{:<verb_width$} (source has no branch \"{}\")",
                        "no-op", self.branch
                    )
                }
            };
            println!("  {:<width$} ({mode}) {detail}", r.name, width = width);
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.jig,
            "branch": self.branch,
            "dry_run": self.dry_run,
            "results": self.results.iter().map(|r| {
                let (status, old, new) = match &r.outcome {
                    RepoOutcome::Updated { old, new } => {
                        let status = if self.dry_run { "would-update" } else { "updated" };
                        (status, old.clone(), Some(new.clone()))
                    }
                    RepoOutcome::NoOp => ("no-op", None, None),
                };
                serde_json::json!({
                    "repo": r.name,
                    "mode": if r.writable { "rw" } else { "ro" },
                    "status": status,
                    "old": old,
                    "new": new,
                })
            }).collect::<Vec<_>>(),
        })
    }
}

pub fn run(
    config: &Config,
    name: &str,
    repo_flag: Option<&str>,
    branch: &str,
    dry_run: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Acquire the single global lock for the whole operation.
    helpers::with_global_lock(config, || {
        sync_locked(config, name, repo_flag, branch, dry_run, format)
    })
}

fn sync_locked(
    config: &Config,
    name: &str,
    repo_flag: Option<&str>,
    branch: &str,
    dry_run: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    let meta = helpers::read_meta(&config.root, name)?;
    let paths = JigPaths::new(&config.root, name);

    // Resolve which repos to sync. Sync is a converge-toward-source operation:
    // by default it reconciles *every* repo in the jig (read-only repos
    // included — they carry no local edits, so refreshing them to the source
    // is safe). `--repo` narrows to a single repo of any mode. There is no
    // writable-only ambiguity to resolve here: that constraint belongs to
    // `merge`, which publishes local work back upstream and must stay
    // single-target.
    let targets: Vec<&RepoSpec> = match repo_flag {
        Some(repo_name) => match meta.repos.iter().find(|r| r.name == repo_name) {
            Some(r) => vec![r],
            None => {
                let available: Vec<_> = meta.repos.iter().map(|r| r.name.as_str()).collect();
                return Err(JigError::RepoNotFound {
                    jig: name.to_string(),
                    repo: repo_name.to_string(),
                    available: available.join(", "),
                });
            }
        },
        None => meta.repos.iter().collect(),
    };

    let mut results = Vec::with_capacity(targets.len());
    for repo in targets {
        let outcome = sync_one_repo(&paths, repo, branch, dry_run, name)?;
        results.push(RepoResult {
            name: repo.name.clone(),
            writable: repo.writable,
            outcome,
        });
    }

    tracing::info!(jig = name, repos = results.len(), dry_run, "sync completed");

    let output = SyncOutput {
        jig: name.to_string(),
        branch: branch.to_string(),
        dry_run,
        results,
    };
    output.print(format);
    Ok(())
}

/// Fetch `branch` from `repo`'s source into the jig copy and advance the local
/// branch ref. For writable (jj-colocated) repos the working copy is left to jj
/// (`jj git import`); for read-only repos the checkout is reset to match.
///
/// In `dry_run` mode the fetch still runs (it only populates the object store
/// and a temporary remote-tracking ref — neither the local branch nor the
/// working tree is touched), so the reported old → new is accurate, but the
/// branch ref, jj import and checkout are all skipped.
fn sync_one_repo(
    paths: &JigPaths,
    repo: &RepoSpec,
    branch: &str,
    dry_run: bool,
    jig_name: &str,
) -> Result<RepoOutcome, JigError> {
    let source_path = PathBuf::from(&repo.source);
    if !source_path.exists() {
        return Err(JigError::Command {
            context: format!("sync jig \"{jig_name}\" repo \"{}\"", repo.name),
            detail: format!("Source repo no longer exists at: {}", repo.source),
        });
    }

    let repo_path = if repo.writable {
        paths.repos_writable.join(&repo.name)
    } else {
        paths.repos_readonly.join(&repo.name)
    };

    let local_ref = format!("refs/heads/{branch}");

    let updated = helpers::with_temp_remote(
        &repo_path,
        &source_path.to_string_lossy(),
        "jig-sync",
        |remote| {
            crate::exec::git::fetch_remote(&repo_path, remote)?;

            // Resolve the source's <branch> exactly (`<remote>/<branch>`), not
            // `FETCH_HEAD`. If it does not resolve, the source has no such
            // branch — e.g. an empty source whose `<branch>` is still unborn,
            // or a typo'd --branch — so there is nothing to pull. Returning
            // `None` lets the caller report a clean no-op rather than crashing
            // on a `FETCH_HEAD` that an empty fetch never wrote.
            let remote_ref = format!("{remote}/{branch}");
            let Ok(new_oid) = crate::exec::git::rev_parse(&repo_path, &remote_ref) else {
                return Ok(None);
            };

            // Old tip (for reporting); absent if the branch did not exist yet.
            let old_oid = crate::exec::git::rev_parse(&repo_path, &local_ref).ok();

            if !dry_run {
                crate::exec::git::update_ref(&repo_path, &local_ref, &new_oid)?;
            }

            Ok(Some((old_oid, new_oid)))
        },
    )?;

    let Some((old_oid, new_oid)) = updated else {
        tracing::info!(
            jig = jig_name,
            repo = %repo.name,
            branch,
            "sync no-op: source has no such branch"
        );
        return Ok(RepoOutcome::NoOp);
    };

    if !dry_run {
        if repo.writable {
            // jj-colocated: import the updated git refs so jj sees the new
            // commits immediately and reconciles its working copy on the next
            // operation.
            crate::exec::jj::git_import(&repo_path)?;
        } else {
            // Plain clone with no jj: the working tree would otherwise stay
            // pinned to the old tip. Force it onto the advanced branch (no local
            // edits to lose in a read-only repo).
            crate::exec::git::checkout_force(&repo_path, branch)?;
        }
    }

    Ok(RepoOutcome::Updated {
        old: old_oid,
        new: new_oid,
    })
}
