use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "bench", about = "Manage microVM workstream benches")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// Bench root directory
    #[arg(long, global = true)]
    pub root: Option<String>,

    /// Symlink directory for VM mounts
    #[arg(long, global = true)]
    pub mount_dir: Option<String>,

    /// Output format
    #[arg(long, global = true, default_value = "human")]
    pub format: OutputFormat,
}

#[derive(Clone, ValueEnum)]
pub enum OutputFormat {
    Human,
    Json,
}

#[derive(Subcommand)]
pub enum Command {
    /// Create a new bench
    Create {
        name: String,
        #[arg(long)]
        description: Option<String>,
        /// Repo spec: <source>:<mode>[:<name>] where mode is rw or ro
        #[arg(long = "repo", required = true)]
        repos: Vec<String>,
        /// Path to prompt file
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Duplicate a bench via reflink copy
    Fork {
        existing: String,
        new_name: String,
        #[arg(long)]
        description: Option<String>,
    },
    /// Permanently delete a bench
    Destroy {
        name: String,
        #[arg(long)]
        force: bool,
    },
    /// List benches
    List {
        /// Substring filter across names and descriptions
        filter: Option<String>,
        #[arg(long)]
        state: Option<String>,
        #[arg(long, short)]
        verbose: bool,
    },
    /// Show detailed bench status
    Status { name: String },
    /// Attach a VM to a bench
    Attach {
        bench_name: String,
        vm_name: String,
    },
    /// Detach VM from a bench
    Detach {
        bench_name: String,
        #[arg(long)]
        vm: Option<String>,
    },
    /// Shelve a bench (clear ephemeral data)
    Shelve { name: String },
    /// Rebase workspace changes into source repo
    Merge {
        name: String,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        workspace: Option<String>,
        #[arg(long, default_value = "main")]
        branch: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Pull upstream changes into bench repo copy
    Sync {
        name: String,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long, default_value = "main")]
        branch: String,
    },
    /// Check for and report inconsistencies
    Doctor {
        /// Automatically fix issues where possible
        #[arg(long)]
        fix: bool,
    },
    /// Generate shell completions
    Completions { shell: clap_complete::Shell },
}
