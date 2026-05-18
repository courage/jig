mod cli;
mod commands;
mod config;
mod error;
mod exec;
mod fs;
mod intent;
mod lock;
mod logging;
mod types;

use clap::Parser;
use cli::{Cli, Command};
use error::{EXIT_ERROR, EXIT_OK};

fn main() {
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

    // Check for stale intent log and recover
    match intent::check_stale_intent(&config.root) {
        Ok(Some(stale_intent)) => {
            tracing::warn!("Found stale intent log from crashed operation, recovering...");
            if let Err(e) = intent::recover(&config.root, &config, &stale_intent) {
                tracing::error!(error = %e, "Failed to recover from stale intent");
            }
        }
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(error = %e, "Failed to check stale intent log");
        }
    }

    // Register Ctrl-C handler
    let config_clone = config.clone();
    if let Err(e) = ctrlc::set_handler(move || {
        if let Ok(Some(stale_intent)) = intent::check_stale_intent(&config_clone.root) {
            let _ = intent::recover(&config_clone.root, &config_clone, &stale_intent);
        }
        std::process::exit(130); // 128 + SIGINT
    }) {
        tracing::warn!(error = %e, "Failed to set Ctrl-C handler");
    }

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
            bench_name,
            vm_name,
        } => commands::attach::run(&config, &bench_name, &vm_name, &cli.format),
        Command::Detach { bench_name, vm } => {
            commands::detach::run(&config, &bench_name, vm.as_deref(), &cli.format)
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
        Command::Doctor {} => commands::doctor::run(&config, &cli.format),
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

fn ensure_root_dirs(config: &config::Config) -> Result<(), error::BenchError> {
    std::fs::create_dir_all(&config.root).map_err(|e| error::BenchError::Io {
        context: format!("creating root directory {}", config.root.display()),
        source: e,
    })?;
    std::fs::create_dir_all(config.root.join("meta")).map_err(|e| error::BenchError::Io {
        context: "creating meta directory".to_string(),
        source: e,
    })?;
    std::fs::create_dir_all(config.root.join("data")).map_err(|e| error::BenchError::Io {
        context: "creating data directory".to_string(),
        source: e,
    })?;
    Ok(())
}
