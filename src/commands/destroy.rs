use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::types::JigPaths;
use chrono::Utc;
use std::path::PathBuf;

struct DestroyOutput {
    name: String,
}

impl CommandOutput for DestroyOutput {
    fn print_human(&self) {
        println!("Destroyed jig \"{}\"", self.name);
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.name,
            "destroyed": true,
        })
    }
}

pub fn run(
    config: &Config,
    name: &str,
    force: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Acquire the single global lock for the whole operation.
    helpers::with_global_lock(config, || destroy_locked(config, name, force, format))
}

fn destroy_locked(
    config: &Config,
    name: &str,
    force: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Validate jig exists (under the global lock)
    let meta = helpers::read_meta(&config.root, name)?;

    // Check no VM attached
    if let Some(vm) = helpers::find_vm_for_jig(config, name)? {
        return Err(JigError::VmAttached {
            name: name.to_string(),
            vm,
        });
    }

    // 5. Check for unmerged work (unless --force)
    if !force {
        let paths = JigPaths::new(&config.root, name);
        let mut unmerged_details = Vec::new();
        let mut workspace_details = Vec::new();

        for repo in meta.repos.iter().filter(|r| r.writable) {
            let jig_repo_path = paths.repos_writable.join(&repo.name);
            let source_path = PathBuf::from(&repo.source);

            let is_jj = jig_repo_path.join(".jj").exists();

            // Source repo must exist to verify merge status
            if !source_path.exists() {
                return Err(JigError::Command {
                    context: format!("destroy jig \"{}\"", name),
                    detail: format!(
                        "Source repo for \"{}\" no longer exists at: {}\n\
                         Cannot verify merge status. Use --force to skip this check.",
                        repo.name, repo.source
                    ),
                });
            }

            // Decide what counts as unmerged work for this repo.
            //
            // For a jj-colocated repo we must see *all* committed work, not just
            // bookmarked work: a commit the agent made without advancing a
            // bookmark has no git ref, so the git-only check below would miss it
            // and destroy would silently discard it. `jj git export` doubles as
            // our jj-availability probe — if it ran (Ok(true)) jj is usable here
            // and we run the jj-native check; if it did not (jj missing or the
            // export failed) we cannot verify jj state at all and must refuse
            // rather than trust the git-only view.
            let unmerged = if is_jj {
                if crate::exec::jj::git_export(&jig_repo_path)? {
                    // Any workspace other than this (primary) one cannot be
                    // snapshotted from here — jj exposes no path to reach it —
                    // so its un-snapshotted on-disk edits are invisible to the
                    // unmerged check below. Refuse rather than assume clean.
                    let others = crate::exec::jj::other_workspaces(&jig_repo_path)?;
                    if !others.is_empty() {
                        workspace_details.push(format!(
                            "  repo \"{}\" ({} workspace{}): {}",
                            repo.name,
                            others.len(),
                            if others.len() == 1 { "" } else { "s" },
                            others.join(", "),
                        ));
                    }

                    // Fetch the source through a jj-owned temp remote so its
                    // bookmarks are visible to the revset and are forgotten on
                    // cleanup (no `<bookmark>@jig-check-*` residue in jj).
                    helpers::with_temp_jj_remote(
                        &jig_repo_path,
                        &source_path.to_string_lossy(),
                        "jig-check",
                        |remote| crate::exec::jj::log_unmerged(&jig_repo_path, remote),
                    )?
                } else {
                    return Err(JigError::Command {
                        context: format!("destroy jig \"{}\"", name),
                        detail: format!(
                            "Repo \"{}\" is jj-colocated but jj is unavailable on this \
                             host (or `jj git export` failed), so jj changes cannot be \
                             verified.\n\
                             git shows nothing to merge, but there may be committed-but-\
                             unbookmarked or uncommitted jj work it cannot see.\n\
                             Re-run destroy on a host with jj, or use --force to destroy \
                             anyway.",
                            repo.name
                        ),
                    });
                }
            } else {
                // Plain-git repo: compare git branches directly.
                helpers::with_temp_remote(
                    &jig_repo_path,
                    &source_path.to_string_lossy(),
                    "jig-check",
                    |remote| {
                        crate::exec::git::fetch_remote(&jig_repo_path, remote)?;
                        crate::exec::git::log_local_only(&jig_repo_path, remote)
                    },
                )?
            };

            if !unmerged.is_empty() {
                let count = unmerged.lines().count();
                let indented: Vec<_> = unmerged.lines().map(|l| format!("    {l}")).collect();
                unmerged_details.push(format!(
                    "  repo \"{}\" ({} commit{}):\n{}",
                    repo.name,
                    count,
                    if count == 1 { "" } else { "s" },
                    indented.join("\n"),
                ));
            }
        }

        // Concrete unmerged commits take priority over the workspace backstop:
        // they name the actual work at risk. If none, an unverifiable workspace
        // still blocks (strict: it may hide un-snapshotted edits we cannot see).
        if !unmerged_details.is_empty() {
            return Err(JigError::UnmergedWork {
                name: name.to_string(),
                detail: unmerged_details.join("\n"),
            });
        }
        if !workspace_details.is_empty() {
            return Err(JigError::UnverifiableWorkspaces {
                name: name.to_string(),
                detail: workspace_details.join("\n"),
            });
        }
    }

    // 6. Write intent
    let intent_path = crate::intent::write_intent(
        &config.root,
        &crate::intent::IntentLog {
            operation: crate::intent::Operation::Destroy {
                jig: name.to_string(),
            },
            started: Utc::now(),
            pid: std::process::id(),
        },
    )?;

    // 7. Remove data and metadata
    let paths = JigPaths::new(&config.root, name);
    if paths.data_dir.exists() {
        std::fs::remove_dir_all(&paths.data_dir).map_err(|e| JigError::Io {
            context: format!("removing data directory for jig \"{}\"", name),
            source: e,
        })?;
    }
    // Fault point: the data dir is gone but the meta file remains and the intent
    // is still set. Recovery must finish the cleanup (remove meta) so no stale
    // half-destroyed jig is left behind.
    crate::fault::maybe_abort("after_data_removed");
    if paths.meta_file.exists() {
        std::fs::remove_file(&paths.meta_file).map_err(|e| JigError::Io {
            context: format!("removing metadata for jig \"{}\"", name),
            source: e,
        })?;
    }

    crate::intent::clear_intent(&intent_path)?;
    tracing::info!(jig = name, "jig destroyed");

    let output = DestroyOutput {
        name: name.to_string(),
    };
    output.print(format);
    Ok(())
}
