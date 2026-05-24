use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::progress::{self, RepoProgress};
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::types::{JigPaths, JigState};

struct ListOutput {
    jigs: Vec<JigEntry>,
    verbose: bool,
}

struct JigEntry {
    name: String,
    description: Option<String>,
    state: JigState,
    vm: Option<String>,
    repos: Vec<String>,
    created: String,
    /// Per-writable-repo jj progress, populated only with `--verbose` (computed
    /// in parallel across jigs). Empty otherwise.
    repo_progress: Vec<RepoProgressEntry>,
}

/// Progress for one writable repo within a jig, for `list --verbose`.
struct RepoProgressEntry {
    name: String,
    /// `None` when unavailable (not colocated / jj failed); see
    /// `commands::progress`.
    progress: Option<RepoProgress>,
}

impl CommandOutput for ListOutput {
    fn print_human(&self) {
        if self.jigs.is_empty() {
            println!("No jigs found.");
            return;
        }

        // Calculate column widths
        let max_name = self
            .jigs
            .iter()
            .map(|b| b.name.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let max_state = 6; // "active" is longest

        if self.verbose {
            println!(
                "{:<width_name$}  {:<width_state$}  {:<8}  {:<18}  {:<20}  DESCRIPTION",
                "NAME", "STATE", "VM", "CREATED", "REPOS",
                width_name = max_name, width_state = max_state,
            );

            for b in &self.jigs {
                let vm = b.vm.as_deref().unwrap_or("-");
                let desc = b.description.as_deref().unwrap_or("");
                let repos = b.repos.join(", ");
                println!(
                    "{:<width_name$}  {:<width_state$}  {:<8}  {:<18}  {:<20}  {}",
                    b.name,
                    b.state.to_string(),
                    vm,
                    b.created,
                    repos,
                    desc,
                    width_name = max_name,
                    width_state = max_state,
                );
                // Per-writable-repo jj progress, one indented line per repo.
                for rp in &b.repo_progress {
                    match rp.progress {
                        Some(p) => println!(
                            "    {}: {} workspace(s), {} revision(s) beyond trunk, {} changed file(s)",
                            rp.name, p.workspaces, p.revisions, p.changed_files
                        ),
                        None => println!("    {}: progress unavailable (not jj-colocated)", rp.name),
                    }
                }
            }
        } else {
            println!(
                "{:<width_name$}  {:<width_state$}  {:<8}  DESCRIPTION",
                "NAME", "STATE", "VM",
                width_name = max_name, width_state = max_state,
            );

            for b in &self.jigs {
                let vm = b.vm.as_deref().unwrap_or("-");
                let desc = b.description.as_deref().unwrap_or("");
                println!(
                    "{:<width_name$}  {:<width_state$}  {:<8}  {}",
                    b.name,
                    b.state.to_string(),
                    vm,
                    desc,
                    width_name = max_name,
                    width_state = max_state,
                );
            }
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jigs": self.jigs.iter().map(|b| serde_json::json!({
                "name": b.name,
                "description": b.description,
                "state": b.state.to_string(),
                "vm": b.vm,
                "repos": b.repos,
                "created": b.created,
                // Per-writable-repo jj progress. Only populated with --verbose
                // (an empty array for a plain `list`). Each entry's "progress"
                // is `null` when unavailable (not colocated / jj failed).
                "repo_progress": b.repo_progress.iter().map(|rp| serde_json::json!({
                    "name": rp.name,
                    "progress": rp.progress.map(|p| serde_json::json!({
                        "workspaces": p.workspaces,
                        "revisions": p.revisions,
                        "changed_files": p.changed_files,
                        "insertions": p.insertions,
                        "deletions": p.deletions,
                    })),
                })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }
}

pub fn run(
    config: &Config,
    filter: Option<&str>,
    state_filter: Option<&str>,
    verbose: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Parse state filter
    let state: Option<JigState> = match state_filter {
        Some("active") => Some(JigState::Active),
        Some(other) => {
            return Err(JigError::Command {
                context: "parsing --state filter".to_string(),
                detail: format!("Unknown state \"{other}\". Valid values: active"),
            });
        }
        None => None,
    };

    // Read all jig metadata
    let names = helpers::list_jig_names(&config.root)?;
    let vm_map = helpers::scan_vm_attachments(config)?;

    let mut jigs = Vec::new();
    // Parallel to `jigs`: each element is the (repo-name, host-path) list of
    // that jig's writable repos, used for the verbose progress pass below.
    let mut writable_paths: Vec<Vec<(String, std::path::PathBuf)>> = Vec::new();
    for name in &names {
        let meta = match helpers::read_meta(&config.root, name) {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(jig = name, error = %e, "skipping jig with unreadable metadata");
                continue;
            }
        };

        // Apply state filter
        if let Some(ref s) = state {
            if meta.jig.state != *s {
                continue;
            }
        }

        // Apply substring filter
        if let Some(f) = filter {
            let f_lower = f.to_lowercase();
            let matches_name = meta.jig.name.to_lowercase().contains(&f_lower);
            let matches_desc = meta
                .jig
                .description
                .as_ref()
                .map(|d| d.to_lowercase().contains(&f_lower))
                .unwrap_or(false);
            if !matches_name && !matches_desc {
                continue;
            }
        }

        // Collect writable repos' host paths up front so `--verbose` progress
        // can be computed (in parallel) without re-reading metadata.
        let paths = JigPaths::new(&config.root, &meta.jig.name);
        let writable_repos: Vec<(String, std::path::PathBuf)> = meta
            .repos
            .iter()
            .filter(|r| r.writable)
            .map(|r| (r.name.clone(), paths.repos_writable.join(&r.name)))
            .collect();

        jigs.push(JigEntry {
            name: meta.jig.name.clone(),
            description: meta.jig.description.clone(),
            state: meta.jig.state,
            vm: vm_map.get(&meta.jig.name).cloned(),
            repos: meta.repos.iter().map(|r| r.name.clone()).collect(),
            created: meta.jig.created.format("%Y-%m-%d %H:%M").to_string(),
            repo_progress: Vec::new(),
        });
        // Stash the writable-repo paths parallel to `jigs` for the verbose pass.
        writable_paths.push(writable_repos);
    }

    // `--verbose` runs a `jj` query per writable repo. DESIGN requires these to
    // run in parallel across jigs to keep latency acceptable; one scoped thread
    // per jig computes all of that jig's repos. Results are live (not cached).
    if verbose {
        std::thread::scope(|scope| {
            let handles: Vec<_> = writable_paths
                .iter()
                .map(|repos| {
                    scope.spawn(move || {
                        repos
                            .iter()
                            .map(|(name, path)| RepoProgressEntry {
                                name: name.clone(),
                                progress: progress::compute(path),
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            for (entry, handle) in jigs.iter_mut().zip(handles) {
                entry.repo_progress = handle.join().expect("progress thread panicked");
            }
        });
    }

    let output = ListOutput { jigs, verbose };
    output.print(format);
    Ok(())
}
