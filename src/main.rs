use jig::cli::{Cli, Command};
use jig::commands;
use jig::config;
use jig::error::{self, EXIT_ERROR, EXIT_OK};
use jig::intent;
use jig::lock::{self, FileLock};
use jig::logging;

use clap::{CommandFactory, Parser};

fn main() {
    clap_complete::env::CompleteEnv::with_factory(Cli::command).complete();

    let cli = Cli::parse();
    logging::init(&cli.format);

    let config = match config::resolve_config(cli.root.as_deref(), cli.mount_dir.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            e.print(&cli.format);
            std::process::exit(EXIT_ERROR);
        }
    };

    // Ensure root directory and meta directory exist
    if let Err(e) = ensure_root_dirs(&config) {
        e.print(&cli.format);
        std::process::exit(EXIT_ERROR);
    }

    // Check for stale intent logs and recover (under locks)
    match intent::check_stale_intents(&config.root) {
        Ok(stale) if !stale.is_empty() => {
            // Acquire global lock (non-blocking). If contended, skip recovery —
            // another process is running and will either complete or leave its
            // own intent for the next startup.
            let global_lock_path = lock::global_lock_path(&config.root);
            match FileLock::try_acquire(&global_lock_path) {
                Ok(_glock) => {
                    for (path, intent_log) in &stale {
                        let jig_name = intent_log.operation.jig_name();

                        // For Destroy recovery, skip per-jig lock (the jig may
                        // not exist, and global lock is sufficient for file deletion).
                        let needs_jig_lock = !matches!(
                            intent_log.operation,
                            intent::Operation::Destroy { .. }
                        );

                        let _jig_lock = if needs_jig_lock {
                            let jig_lock_path =
                                lock::jig_lock_path(&config.root, jig_name);
                            match FileLock::try_acquire(&jig_lock_path) {
                                Ok(lk) => Some(lk),
                                Err(_) => {
                                    tracing::debug!(
                                        jig = jig_name,
                                        "skipping recovery for locked jig"
                                    );
                                    continue;
                                }
                            }
                        } else {
                            None
                        };

                        tracing::warn!(
                            path = %path.display(),
                            "Recovering stale intent from crashed operation"
                        );
                        if let Err(e) =
                            intent::recover(&config.root, &config, path, intent_log)
                        {
                            tracing::error!(error = %e, "Failed to recover stale intent");
                        }
                    }
                }
                Err(_) => {
                    tracing::debug!("global lock contended, deferring intent recovery");
                }
            }
        }
        Ok(_) => {} // no stale intents
        Err(e) => {
            tracing::warn!(error = %e, "Failed to check stale intent logs");
        }
    }

    // Register Ctrl-C handler — sets an atomic flag for cooperative cancellation.
    // First Ctrl-C: set flag, checked between operation steps via check_interrupted().
    // Second Ctrl-C: abort immediately (no cleanup, no destructors).
    // Stale intent recovery on next startup handles any partial state left behind.
    jig::install_signal_handler();

    let result = match cli.command {
        Command::Create {
            name,
            description,
            repos,
            prompt,
        } => commands::create::run(
            &config,
            &name,
            description.as_deref(),
            &repos,
            prompt.as_deref(),
            &cli.format,
        ),
        Command::Fork {
            existing,
            new_name,
            description,
        } => commands::fork::run(
            &config,
            &existing,
            &new_name,
            description.as_deref(),
            &cli.format,
        ),
        Command::Destroy { name, force } => {
            commands::destroy::run(&config, &name, force, &cli.format)
        }
        Command::List {
            filter,
            state,
            verbose,
        } => commands::list::run(
            &config,
            filter.as_deref(),
            state.as_deref(),
            verbose,
            &cli.format,
        ),
        Command::Status { name } => commands::status::run(&config, &name, &cli.format),
        Command::Attach {
            jig_name,
            vm_name,
        } => commands::attach::run(&config, &jig_name, &vm_name, &cli.format),
        Command::Detach { jig_name, vm } => {
            commands::detach::run(&config, &jig_name, vm.as_deref(), &cli.format)
        }
        Command::Shelve { name } => commands::shelve::run(&config, &name, &cli.format),
        Command::Merge {
            name,
            repo,
            workspace,
            branch,
            dry_run,
        } => commands::merge::run(
            &config,
            &name,
            repo.as_deref(),
            workspace.as_deref(),
            &branch,
            dry_run,
            &cli.format,
        ),
        Command::Sync {
            name,
            repo,
            branch,
        } => commands::sync::run(&config, &name, repo.as_deref(), &branch, &cli.format),
        Command::Doctor { fix } => commands::doctor::run(&config, fix, &cli.format),
        Command::Completions { shell } => commands::completions::run(shell),
    };

    match result {
        Ok(()) => std::process::exit(EXIT_OK),
        Err(e) => {
            e.print(&cli.format);
            std::process::exit(e.exit_code());
        }
    }
}

fn ensure_root_dirs(config: &config::Config) -> Result<(), error::JigError> {
    std::fs::create_dir_all(&config.root).map_err(|e| error::JigError::Io {
        context: format!("creating root directory {}", config.root.display()),
        source: e,
    })?;
    std::fs::create_dir_all(config.root.join("meta")).map_err(|e| error::JigError::Io {
        context: "creating meta directory".to_string(),
        source: e,
    })?;
    std::fs::create_dir_all(config.root.join("data")).map_err(|e| error::JigError::Io {
        context: "creating data directory".to_string(),
        source: e,
    })?;
    Ok(())
}
