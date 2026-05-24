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

        for repo in meta.repos.iter().filter(|r| r.writable) {
            let jig_repo_path = paths.repos_writable.join(&repo.name);
            let source_path = PathBuf::from(&repo.source);

            // Export jj bookmarks to git refs so all bookmarked work is visible
            let is_jj = jig_repo_path.join(".jj").exists();
            let exported = crate::exec::jj::git_export(&jig_repo_path)?;
            if is_jj && !exported {
                return Err(JigError::Command {
                    context: format!("destroy jig \"{}\"", name),
                    detail: format!(
                        "jj git export failed for repo \"{}\"; cannot verify merge status.\n\
                         Use --force to skip this check.",
                        repo.name
                    ),
                });
            }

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

            // Fetch source into jig repo as temp remote, then compare branches
            let unmerged = helpers::with_temp_remote(
                &jig_repo_path,
                &source_path.to_string_lossy(),
                "jig-check",
                |remote| {
                    crate::exec::git::fetch_remote(&jig_repo_path, remote)?;
                    crate::exec::git::log_local_only(&jig_repo_path, remote)
                },
            )?;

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

        if !unmerged_details.is_empty() {
            return Err(JigError::UnmergedWork {
                name: name.to_string(),
                detail: unmerged_details.join("\n"),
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
