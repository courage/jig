use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "jig", about = "Manage microVM workstream jigs")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// Jig root directory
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
    /// Create a new jig
    Create {
        name: String,
        #[arg(long)]
        description: Option<String>,
        /// Repo spec: <source>:<mode>[:<name>] where mode is rw or ro
        #[arg(long = "repo")]
        repos: Vec<String>,
        /// Path to prompt file
        #[arg(long)]
        prompt: Option<String>,
    },
    /// Duplicate a jig via reflink copy
    Fork {
        existing: String,
        new_name: String,
        #[arg(long)]
        description: Option<String>,
    },
    /// Permanently delete a jig
    Destroy {
        name: String,
        #[arg(long)]
        force: bool,
    },
    /// List jigs
    List {
        /// Substring filter across names and descriptions
        filter: Option<String>,
        #[arg(long)]
        state: Option<String>,
        #[arg(long, short)]
        verbose: bool,
    },
    /// Show detailed jig status
    Status { name: String },
    /// Attach a VM to a jig
    Attach {
        jig_name: String,
        vm_name: String,
    },
    /// Detach VM from a jig
    Detach {
        jig_name: String,
        #[arg(long)]
        vm: Option<String>,
    },
    /// Shelve a jig (clear ephemeral data)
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
    /// Pull upstream changes into jig repo copy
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
