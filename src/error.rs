use std::path::PathBuf;
use thiserror::Error;

/// Exit codes.
pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_LOCK: i32 = 2;

#[derive(Debug, Error)]
pub enum JigError {
    // --- Lifecycle errors ---
    #[error("Jig \"{name}\" already exists.\nTo fork it: jig fork {name} <new-name>\nTo destroy and recreate: jig destroy {name}")]
    JigExists { name: String },

    #[error("Jig \"{name}\" not found.\nAvailable jigs: {available}")]
    JigNotFound { name: String, available: String },

    #[error("Jig \"{name}\" has VM {vm} attached.\nDetach first: jig detach {name}")]
    VmAttached { name: String, vm: String },

    #[error("Jig \"{name}\" has unmerged work:\n{detail}\nTo force destroy: jig destroy {name} --force")]
    UnmergedWork { name: String, detail: String },

    #[error("Jig \"{name}\" has jj workspaces destroy cannot inspect for un-snapshotted edits:\n{detail}\njj exposes no path to reach a non-primary workspace from here, so any uncommitted changes in them cannot be seen and would be lost.\nSave any wanted work, then remove each with `jj workspace forget <name>` (run in the repo), or force destroy: jig destroy {name} --force")]
    UnverifiableWorkspaces { name: String, detail: String },

    // --- VM errors ---
    #[error("VM {vm} is already attached to jig \"{jig}\".\nTo detach: jig detach {jig}\nTo use a different VM: jig attach <jig> <other-vm>")]
    VmAlreadyAttached { vm: String, jig: String },

    #[error("Jig \"{name}\" already has VM {vm} attached.\nDetach first: jig detach {name}")]
    JigAlreadyHasVm { name: String, vm: String },

    #[error("No VM attached to jig \"{name}\".\nTo attach: jig attach {name} <vm-name>")]
    NoVmAttached { name: String },

    #[error("VM {vm} failed to start: {reason}\nCheck the VM with your VMM's status command.\nThe symlink has been removed; the jig is active with no VM.")]
    VmStartFailed { vm: String, reason: String },

    #[error("Invalid VMM configuration: {detail}")]
    InvalidVmmConfig { detail: String },

    // --- Repo errors ---
    #[error("Repo name collision: sources {sources} both resolve to \"{name}\".\nUse explicit names: --repo <source>:rw:{name}-a --repo <source>:ro:{name}-b")]
    RepoNameCollision { name: String, sources: String },

    #[error("Multiple writable repos in jig \"{jig}\": {repos}\nSpecify which: jig {command} {jig} --repo <name>")]
    AmbiguousRepo {
        jig: String,
        repos: String,
        command: String,
    },

    #[error("Repo \"{repo}\" not found in jig \"{jig}\".\nAvailable repos: {available}")]
    RepoNotFound {
        jig: String,
        repo: String,
        available: String,
    },

    // --- Schema errors ---
    #[error("Metadata for jig \"{name}\" uses schema version {found}, but this tool supports up to version {supported}.\nUpgrade the jig tool to read this metadata.")]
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

    #[error("vm command {context}: {detail}")]
    VmCommandFailed { context: String, detail: String },

    #[error("copy {context}: {detail}")]
    CopyFailed { context: String, detail: String },

    #[error("{context}: timed out after {timeout_secs}s")]
    Timeout { context: String, timeout_secs: u64 },

    // --- Repo spec errors ---
    #[error("{0}")]
    InvalidRepoSpec(String),

    // --- Lock errors ---
    #[error("Another jig operation is in progress (lock held on {path}).\nWait for it to finish, or check for stale locks with: jig doctor")]
    LockContention { path: PathBuf },

    #[error("Lock file {path} has wrong permissions (owned by another user).\nFix with: jig doctor --fix")]
    LockPermission { path: PathBuf },

    // --- Signal errors ---
    #[error("Operation interrupted by Ctrl-C")]
    Interrupted,
}

impl JigError {
    pub fn exit_code(&self) -> i32 {
        match self {
            JigError::LockContention { .. } | JigError::LockPermission { .. } => EXIT_LOCK,
            JigError::Interrupted => 130,
            _ => EXIT_ERROR,
        }
    }

    pub fn error_kind(&self) -> &'static str {
        match self {
            JigError::JigExists { .. } => "JigExists",
            JigError::JigNotFound { .. } => "JigNotFound",
            JigError::VmAttached { .. } => "VmAttached",
            JigError::UnmergedWork { .. } => "UnmergedWork",
            JigError::UnverifiableWorkspaces { .. } => "UnverifiableWorkspaces",
            JigError::VmAlreadyAttached { .. } => "VmAlreadyAttached",
            JigError::JigAlreadyHasVm { .. } => "JigAlreadyHasVm",
            JigError::NoVmAttached { .. } => "NoVmAttached",
            JigError::VmStartFailed { .. } => "VmStartFailed",
            JigError::InvalidVmmConfig { .. } => "InvalidVmmConfig",
            JigError::RepoNameCollision { .. } => "RepoNameCollision",
            JigError::AmbiguousRepo { .. } => "AmbiguousRepo",
            JigError::RepoNotFound { .. } => "RepoNotFound",
            JigError::UnsupportedSchema { .. } => "UnsupportedSchema",
            JigError::Io { .. } => "Io",
            JigError::TomlSerialize { .. } => "TomlSerialize",
            JigError::TomlParse { .. } => "TomlParse",
            JigError::Command { .. } => "Command",
            JigError::GitFailed { .. } => "GitFailed",
            JigError::VmCommandFailed { .. } => "VmCommandFailed",
            JigError::CopyFailed { .. } => "CopyFailed",
            JigError::Timeout { .. } => "Timeout",
            JigError::InvalidRepoSpec(_) => "InvalidRepoSpec",
            JigError::LockContention { .. } => "LockContention",
            JigError::LockPermission { .. } => "LockPermission",
            JigError::Interrupted => "Interrupted",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_interrupted_exit_code_is_130() {
        assert_eq!(JigError::Interrupted.exit_code(), 130);
    }

    #[test]
    fn test_interrupted_error_kind() {
        assert_eq!(JigError::Interrupted.error_kind(), "Interrupted");
    }
}
