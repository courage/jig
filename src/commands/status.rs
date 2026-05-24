use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::progress::{self, RepoProgress};
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::exec::VmManager;
use crate::types::JigPaths;

struct StatusOutput {
    name: String,
    description: Option<String>,
    state: String,
    created: String,
    last_active: Option<String>,
    last_merged: Option<String>,
    vm: Option<String>,
    vm_stale: bool,
    vm_failed: bool,
    repos: Vec<RepoStatus>,
    disk_usage: Option<String>,
}

struct RepoStatus {
    name: String,
    source: String,
    writable: bool,
    host_path: String,
    /// jj-derived progress for writable repos. `None` when not applicable
    /// (read-only repo) or unavailable (not colocated / jj failed); see
    /// `commands::progress`.
    progress: Option<RepoProgress>,
}

impl CommandOutput for StatusOutput {
    fn print_human(&self) {
        println!("Jig: {}", self.name);
        if let Some(ref desc) = self.description {
            println!("  Description: {desc}");
        }
        println!("  State: {}", self.state);
        println!("  Created: {}", self.created);
        if let Some(ref la) = self.last_active {
            println!("  Last active: {la}");
        }
        if let Some(ref lm) = self.last_merged {
            println!("  Last merged: {lm}");
        }

        match &self.vm {
            Some(vm) if self.vm_failed => {
                println!("  VM: {vm} (FAILED — unit in failed state)");
            }
            Some(vm) if self.vm_stale => {
                println!("  VM: {vm} (STALE — unit not active)");
            }
            Some(vm) => {
                println!("  VM: {vm}");
                println!("  Note: VM attached; repos may be under active modification.");
            }
            None => {
                println!("  VM: (none)");
            }
        }

        println!("  Repos:");
        for repo in &self.repos {
            let mode = if repo.writable { "rw" } else { "ro" };
            println!("    {} ({}) — source: {}", repo.name, mode, repo.source);
            println!("      host path: {}", repo.host_path);
            if repo.writable {
                match repo.progress {
                    Some(p) => {
                        println!(
                            "      progress: {} workspace(s), {} revision(s) beyond trunk, \
                             {} changed file(s) (+{} -{})",
                            p.workspaces, p.revisions, p.changed_files, p.insertions, p.deletions
                        );
                    }
                    None => {
                        println!("      progress: (unavailable — repo is not jj-colocated)");
                    }
                }
            }
        }

        if let Some(ref du) = self.disk_usage {
            println!("  Disk usage: {du}");
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "description": self.description,
            "state": self.state,
            "created": self.created,
            "last_active": self.last_active,
            "last_merged": self.last_merged,
            "vm": self.vm,
            "vm_stale": self.vm_stale,
            "vm_failed": self.vm_failed,
            "repos": self.repos.iter().map(|r| serde_json::json!({
                "name": r.name,
                "source": r.source,
                "writable": r.writable,
                "host_path": r.host_path,
                // jj-derived progress. `null` when unavailable (read-only repo,
                // not colocated, or a jj query failed). Object otherwise.
                "progress": r.progress.map(|p| serde_json::json!({
                    "workspaces": p.workspaces,
                    "revisions": p.revisions,
                    "changed_files": p.changed_files,
                    "insertions": p.insertions,
                    "deletions": p.deletions,
                })),
            })).collect::<Vec<_>>(),
            "disk_usage": self.disk_usage,
        })
    }
}

pub fn run(config: &Config, name: &str, format: &OutputFormat) -> Result<(), JigError> {
    let meta = helpers::read_meta(&config.root, name)?;
    let paths = JigPaths::new(&config.root, name);

    // Check VM attachment
    let vm = helpers::find_vm_for_jig(config, name)?;
    let (vm_stale, vm_failed) = if let Some(ref vm_name) = vm {
        match config.vm_manager().state(vm_name) {
            Ok(crate::exec::VmState::Active) => (false, false),
            Ok(crate::exec::VmState::Failed) => (false, true),
            Ok(crate::exec::VmState::Inactive) => (true, false),
            Err(_) => (true, false), // can't check, assume stale
        }
    } else {
        (false, false)
    };

    // Build repo status
    let repos: Vec<RepoStatus> = meta
        .repos
        .iter()
        .map(|r| {
            let host_path = if r.writable {
                paths.repos_writable.join(&r.name)
            } else {
                paths.repos_readonly.join(&r.name)
            };
            // Only writable repos hold agent work; compute jj progress for them
            // (best-effort — `None` if not colocated or jj is unavailable).
            let progress = if r.writable {
                progress::compute(&host_path)
            } else {
                None
            };
            RepoStatus {
                name: r.name.clone(),
                source: r.source.clone(),
                writable: r.writable,
                host_path: host_path.to_string_lossy().to_string(),
                progress,
            }
        })
        .collect();

    // Compute disk usage (best-effort)
    let disk_usage = compute_disk_usage(&paths.data_dir);

    let output = StatusOutput {
        name: meta.jig.name.clone(),
        description: meta.jig.description.clone(),
        state: meta.jig.state.to_string(),
        created: meta.jig.created.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
        last_active: meta
            .jig
            .last_active
            .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string()),
        last_merged: meta
            .jig
            .last_merged
            .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string()),
        vm,
        vm_stale,
        vm_failed,
        repos,
        disk_usage,
    };
    output.print(format);
    Ok(())
}

fn compute_disk_usage(data_dir: &std::path::Path) -> Option<String> {
    let output = std::process::Command::new("du")
        .args(["-sh"])
        .arg(data_dir)
        .output()
        .ok()?;
    if output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let size = stdout.split_whitespace().next()?;
        Some(size.to_string())
    } else {
        None
    }
}
