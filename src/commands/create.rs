use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::fs::RollbackGuard;
use crate::types::{
    parse_repo_flag, derive_repo_name, JigInfo, JigMeta, JigPaths, JigState, RepoSpec,
    CURRENT_SCHEMA,
};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;

struct CreateOutput {
    name: String,
    repos: Vec<RepoSpec>,
    data_dir: PathBuf,
    prompt_path: Option<PathBuf>,
}

impl CommandOutput for CreateOutput {
    fn print_human(&self) {
        println!("Created jig \"{}\"", self.name);
        println!("  data: {}", self.data_dir.display());
        for repo in &self.repos {
            let mode = if repo.writable { "rw" } else { "ro" };
            println!("  repo: {} ({}) from {}", repo.name, mode, repo.source);
        }
        if let Some(path) = &self.prompt_path {
            println!("  tip: to add a task prompt, edit {}", path.display());
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.name,
            "data_dir": self.data_dir.to_string_lossy(),
            "repos": self.repos.iter().map(|r| serde_json::json!({
                "name": r.name,
                "source": r.source,
                "writable": r.writable,
            })).collect::<Vec<_>>(),
        })
    }
}

pub fn run(
    config: &Config,
    name: &str,
    description: Option<&str>,
    repo_flags: &[String],
    prompt_path: Option<&str>,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Acquire the single global lock for the whole operation.
    helpers::with_global_lock(config, || {
        create_locked(config, name, description, repo_flags, prompt_path, format)
    })
}

fn create_locked(
    config: &Config,
    name: &str,
    description: Option<&str>,
    repo_flags: &[String],
    prompt_path: Option<&str>,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // 1. Parse repo flags
    let parsed: Vec<_> = repo_flags
        .iter()
        .map(|f| parse_repo_flag(f))
        .collect::<Result<_, _>>()?;

    // 2. Derive names, detect collisions
    let mut repos = Vec::new();
    let mut name_sources: HashMap<String, Vec<String>> = HashMap::new();
    for flag in &parsed {
        let repo_name = flag
            .explicit_name
            .clone()
            .unwrap_or_else(|| derive_repo_name(&flag.source));
        name_sources
            .entry(repo_name.clone())
            .or_default()
            .push(flag.source.clone());
        repos.push(RepoSpec {
            name: repo_name,
            source: flag.source.clone(),
            writable: flag.writable,
        });
    }
    for (repo_name, sources) in &name_sources {
        if sources.len() > 1 {
            return Err(JigError::RepoNameCollision {
                name: repo_name.clone(),
                sources: sources.join(", "),
            });
        }
    }

    // 3. Check jig doesn't already exist
    let paths = JigPaths::new(&config.root, name);
    if paths.meta_file.exists() || paths.data_dir.exists() {
        return Err(JigError::JigExists {
            name: name.to_string(),
        });
    }

    // 4. Write intent
    let intent_path = crate::intent::write_intent(
        &config.root,
        &crate::intent::IntentLog {
            operation: crate::intent::Operation::Create {
                jig: name.to_string(),
            },
            started: Utc::now(),
            pid: std::process::id(),
        },
    )?;

    // 5. Create directory tree with rollback guard
    let mut guard = RollbackGuard::new(paths.data_dir.clone());
    paths.create_dirs().map_err(|e| JigError::Io {
        context: format!("creating directory tree for jig \"{}\"", name),
        source: e,
    })?;
    crate::fault::maybe_abort("mid_create");

    // 6. Clone repos
    for (i, repo) in repos.iter().enumerate() {
        if i > 0 {
            crate::check_interrupted()?;
        }
        let dest = if repo.writable {
            paths.repos_writable.join(&repo.name)
        } else {
            paths.repos_readonly.join(&repo.name)
        };

        if is_url(&repo.source) {
            // URL: clone via bare cache
            let cache_dir = config.root.join(".cache").join("repos");
            std::fs::create_dir_all(&cache_dir).map_err(|e| JigError::Io {
                context: "creating repo cache directory".to_string(),
                source: e,
            })?;
            let mut hasher = Sha256::new();
            hasher.update(repo.source.as_bytes());
            let hash = format!("{:x}", hasher.finalize());
            let cache_path = cache_dir.join(&hash);

            if !cache_path.exists() {
                tracing::info!(url = %repo.source, "cloning remote repo to cache");
                crate::exec::git::clone_bare(&repo.source, &cache_path)?;
            }

            tracing::info!(repo = %repo.name, "cloning from cache");
            crate::exec::git::clone_from_local(&cache_path, &dest)?;
        } else {
            // Local path: reflink copy
            let source_path = PathBuf::from(&repo.source);
            if !source_path.exists() {
                return Err(JigError::Command {
                    context: format!("cloning repo \"{}\"", repo.name),
                    detail: format!("source path does not exist: {}", repo.source),
                });
            }
            tracing::info!(repo = %repo.name, source = %repo.source, "cloning local repo");
            crate::exec::git::clone_from_local(&source_path, &dest)?;
        }

        // 7. Post-clone setup
        if repo.writable {
            // Initialize jj colocated workspace. This is best-effort: jj is
            // optional (see exec::jj::jj_bin). If jj is not installed the spawn
            // fails with NotFound and we leave a usable plain-git repo, logging
            // at info; any other jj failure is logged as a warning. Either way
            // create succeeds.
            if let Err(e) = crate::exec::jj::init_colocate(&dest) {
                if crate::exec::jj::is_unavailable(&e) {
                    tracing::info!(repo = %repo.name, "jj not available; creating plain-git repo without colocation");
                } else {
                    tracing::warn!(repo = %repo.name, error = %e, "jj init failed; leaving plain-git repo");
                }
            }
        }
        // Strip remotes from all repo copies
        if let Err(e) = crate::exec::git::remove_remotes(&dest) {
            tracing::warn!(repo = %repo.name, error = %e, "failed to remove remotes");
        }
    }

    // 8. Copy prompt file if provided
    if let Some(prompt_src) = prompt_path {
        std::fs::copy(prompt_src, &paths.prompt).map_err(|e| JigError::Io {
            context: format!("copying prompt file from {}", prompt_src),
            source: e,
        })?;
    }

    // 9. Pre-create the global lock file so sudo commands (attach/detach) open
    //    an existing user-owned file instead of creating a root-owned one.
    let _ = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(crate::lock::global_lock_path(&config.root));

    // 10. Write metadata
    let now = Utc::now();
    let meta = JigMeta {
        schema: CURRENT_SCHEMA,
        jig: JigInfo {
            name: name.to_string(),
            description: description.map(String::from),
            state: JigState::Active,
            created: now,
            last_active: Some(now),
            last_merged: None,
        },
        repos: repos.clone(),
    };
    helpers::write_meta(&config.root, name, &meta)?;

    // 11. Success — disarm rollback guard
    guard.disarm();
    crate::intent::clear_intent(&intent_path)?;

    tracing::info!(jig = name, "jig created");

    let output = CreateOutput {
        name: name.to_string(),
        repos,
        data_dir: paths.data_dir,
        prompt_path: if prompt_path.is_none() {
            Some(paths.prompt)
        } else {
            None
        },
    };
    output.print(format);
    Ok(())
}

fn is_url(source: &str) -> bool {
    source.starts_with("http://")
        || source.starts_with("https://")
        || source.starts_with("git://")
        || source.starts_with("ssh://")
        || source.contains("@") && source.contains(":")
}
