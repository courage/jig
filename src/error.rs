use std::path::PathBuf;
use thiserror::Error;

/// Exit codes.
pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_LOCK: i32 = 2;
#[allow(dead_code)]
pub const EXIT_PARTIAL: i32 = 3;

#[derive(Debug, Error)]
pub enum BenchError {
    // --- Lifecycle errors ---
    #[error("Bench \"{name}\" already exists.\nTo fork it: bench fork {name} <new-name>\nTo destroy and recreate: bench destroy {name}")]
    BenchExists { name: String },

    #[error("Bench \"{name}\" not found.\nAvailable benches: {available}")]
    BenchNotFound { name: String, available: String },

    #[error("Bench \"{name}\" has VM {vm} attached.\nDetach first: bench detach {name}")]
    VmAttached { name: String, vm: String },

    #[error("Bench \"{name}\" has unmerged workspaces: {workspaces}\nTo force destroy: bench destroy {name} --force")]
    UnmergedWorkspaces { name: String, workspaces: String },

    // --- VM errors ---
    #[error("VM {vm} is already attached to bench \"{bench}\".\nTo detach: bench detach {bench}\nTo use a different VM: bench attach <bench> <other-vm>")]
    VmAlreadyAttached { vm: String, bench: String },

    #[error("Bench \"{name}\" already has VM {vm} attached.\nDetach first: bench detach {name}")]
    BenchAlreadyHasVm { name: String, vm: String },

    #[error("No VM attached to bench \"{name}\".\nTo attach: bench attach {name} <vm-name>")]
    NoVmAttached { name: String },

    #[error("VM {vm} failed to start: {reason}\nCheck: systemctl status microvm@{vm}.service\nThe symlink has been removed; the bench is active with no VM.")]
    VmStartFailed { vm: String, reason: String },

    // --- Repo errors ---
    #[error("Repo name collision: sources {sources} both resolve to \"{name}\".\nUse explicit names: --repo <source>:rw:{name}-a --repo <source>:ro:{name}-b")]
    RepoNameCollision { name: String, sources: String },

    #[error("Multiple writable repos in bench \"{bench}\": {repos}\nSpecify which: bench {command} {bench} --repo <name>")]
    AmbiguousRepo {
        bench: String,
        repos: String,
        command: String,
    },

    // --- Schema errors ---
    #[error("Metadata for bench \"{name}\" uses schema version {found}, but this tool supports up to version {supported}.\nUpgrade the bench tool to read this metadata.")]
    UnsupportedSchema {
        name: String,
        found: u32,
        supported: u32,
    },

    // --- Config / IO ---
    #[error("{context}: {source}")]
    Io {
        context: String,
        #[source]
        source: std::io::Error,
    },

    #[error("{context}: {source}")]
    TomlSerialize {
        context: String,
        #[source]
        source: toml::ser::Error,
    },

    #[error("{context}: {source}")]
    TomlParse {
        context: String,
        #[source]
        source: toml::de::Error,
    },

    #[error("{context}: {detail}")]
    Command { context: String, detail: String },

    // --- Subprocess errors (split from Command) ---
    #[error("git {context}: {detail}")]
    GitFailed { context: String, detail: String },

    #[error("systemctl {context}: {detail}")]
    SystemctlFailed { context: String, detail: String },

    #[error("copy {context}: {detail}")]
    CopyFailed { context: String, detail: String },

    #[error("{context}: timed out after {timeout_secs}s")]
    Timeout { context: String, timeout_secs: u64 },

    // --- Repo spec errors ---
    #[error("{0}")]
    InvalidRepoSpec(String),

    // --- Lock errors ---
    #[error("Another bench operation is in progress (lock held on {path}).\nWait for it to finish, or check for stale locks with: bench doctor")]
    LockContention { path: PathBuf },
}

impl BenchError {
    pub fn exit_code(&self) -> i32 {
        match self {
            BenchError::LockContention { .. } => EXIT_LOCK,
            _ => EXIT_ERROR,
        }
    }

    pub fn error_kind(&self) -> &'static str {
        match self {
            BenchError::BenchExists { .. } => "BenchExists",
            BenchError::BenchNotFound { .. } => "BenchNotFound",
            BenchError::VmAttached { .. } => "VmAttached",
            BenchError::UnmergedWorkspaces { .. } => "UnmergedWorkspaces",
            BenchError::VmAlreadyAttached { .. } => "VmAlreadyAttached",
            BenchError::BenchAlreadyHasVm { .. } => "BenchAlreadyHasVm",
            BenchError::NoVmAttached { .. } => "NoVmAttached",
            BenchError::VmStartFailed { .. } => "VmStartFailed",
            BenchError::RepoNameCollision { .. } => "RepoNameCollision",
            BenchError::AmbiguousRepo { .. } => "AmbiguousRepo",
            BenchError::UnsupportedSchema { .. } => "UnsupportedSchema",
            BenchError::Io { .. } => "Io",
            BenchError::TomlSerialize { .. } => "TomlSerialize",
            BenchError::TomlParse { .. } => "TomlParse",
            BenchError::Command { .. } => "Command",
            BenchError::GitFailed { .. } => "GitFailed",
            BenchError::SystemctlFailed { .. } => "SystemctlFailed",
            BenchError::CopyFailed { .. } => "CopyFailed",
            BenchError::Timeout { .. } => "Timeout",
            BenchError::InvalidRepoSpec(_) => "InvalidRepoSpec",
            BenchError::LockContention { .. } => "LockContention",
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "error": {
                "kind": self.error_kind(),
                "message": self.to_string(),
            }
        })
    }

    pub fn print(&self, format: &crate::cli::OutputFormat) {
        match format {
            crate::cli::OutputFormat::Human => {
                eprintln!("error: {self}");
            }
            crate::cli::OutputFormat::Json => {
                let json = serde_json::to_string_pretty(&self.to_json()).unwrap();
                eprintln!("{json}");
            }
        }
    }
}
