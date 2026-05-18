use crate::config::Config;
use crate::error::BenchError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Write;
use std::path::Path;

const INTENT_FILE: &str = ".intent";

#[derive(Debug, Serialize, Deserialize)]
pub struct IntentLog {
    pub operation: Operation,
    pub started: DateTime<Utc>,
    pub pid: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Operation {
    Attach {
        bench: String,
        vm: String,
        phase: AttachPhase,
    },
    Detach {
        bench: String,
        vm: String,
        phase: DetachPhase,
    },
    Create {
        bench: String,
    },
    Destroy {
        bench: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub enum AttachPhase {
    SymlinkUpdated,
    VmStarted,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum DetachPhase {
    VmStopped,
}

pub fn write_intent(root: &Path, intent: &IntentLog) -> Result<(), BenchError> {
    let path = root.join(INTENT_FILE);
    let content = toml::to_string(intent).map_err(|e| BenchError::TomlSerialize {
        context: "serializing intent log".to_string(),
        source: e,
    })?;
    let mut file = File::create(&path).map_err(|e| BenchError::Io {
        context: format!("creating intent log {}", path.display()),
        source: e,
    })?;
    file.write_all(content.as_bytes())
        .map_err(|e| BenchError::Io {
            context: "writing intent log".to_string(),
            source: e,
        })?;
    file.sync_all().map_err(|e| BenchError::Io {
        context: "syncing intent log".to_string(),
        source: e,
    })?;
    Ok(())
}

pub fn clear_intent(root: &Path) -> Result<(), BenchError> {
    let path = root.join(INTENT_FILE);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(BenchError::Io {
            context: "clearing intent log".to_string(),
            source: e,
        }),
    }
}

/// Check for stale intent on startup. Called from main before dispatch.
pub fn check_stale_intent(root: &Path) -> Result<Option<IntentLog>, BenchError> {
    let path = root.join(INTENT_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let content = std::fs::read_to_string(&path).map_err(|e| BenchError::Io {
        context: "reading intent log".to_string(),
        source: e,
    })?;
    let intent: IntentLog = toml::from_str(&content).map_err(|e| BenchError::TomlParse {
        context: "parsing intent log".to_string(),
        source: e,
    })?;
    if process_alive(intent.pid) {
        return Ok(None); // operation still in progress
    }
    Ok(Some(intent))
}

/// Recover from a stale intent.
pub fn recover(root: &Path, config: &Config, intent: &IntentLog) -> Result<(), BenchError> {
    match &intent.operation {
        Operation::Attach {
            bench,
            vm,
            phase: AttachPhase::SymlinkUpdated,
        } => {
            let link = config.mount_dir.join(vm);
            let _ = std::fs::remove_file(&link);
            tracing::warn!(
                bench,
                vm,
                "Recovered from interrupted attach: removed stale symlink"
            );
        }
        Operation::Attach {
            bench,
            vm,
            phase: AttachPhase::VmStarted,
        } => {
            // VM was started, try to stop it and remove symlink
            let _ = crate::exec::systemctl::stop_vm(vm);
            let link = config.mount_dir.join(vm);
            let _ = std::fs::remove_file(&link);
            tracing::warn!(
                bench,
                vm,
                "Recovered from interrupted attach: stopped VM and removed symlink"
            );
        }
        Operation::Detach {
            bench: _,
            vm,
            phase: DetachPhase::VmStopped,
        } => {
            let link = config.mount_dir.join(vm);
            let _ = std::fs::remove_file(&link);
            tracing::warn!(vm, "Recovered from interrupted detach: removed stale symlink");
        }
        Operation::Create { bench } => {
            // Partial create — RollbackGuard should have handled this, but clean up if not
            let data_dir = root.join("data").join(bench);
            let meta_file = root.join("meta").join(format!("{bench}.toml"));
            let _ = std::fs::remove_dir_all(&data_dir);
            let _ = std::fs::remove_file(&meta_file);
            tracing::warn!(bench, "Recovered from interrupted create: cleaned up partial state");
        }
        Operation::Destroy { bench } => {
            // Partial destroy — data may be partially removed. Finish it.
            let data_dir = root.join("data").join(bench);
            let meta_file = root.join("meta").join(format!("{bench}.toml"));
            let _ = std::fs::remove_dir_all(&data_dir);
            let _ = std::fs::remove_file(&meta_file);
            tracing::warn!(bench, "Recovered from interrupted destroy: finished cleanup");
        }
    }
    clear_intent(root)?;
    Ok(())
}

fn process_alive(pid: u32) -> bool {
    // signal 0 checks if process exists without sending a signal
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid as i32),
        None, // signal 0
    )
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_write_read_clear_roundtrip() {
        let dir = TempDir::new().unwrap();
        let intent = IntentLog {
            operation: Operation::Attach {
                bench: "test-bench".to_string(),
                vm: "vm-1".to_string(),
                phase: AttachPhase::SymlinkUpdated,
            },
            started: Utc::now(),
            pid: std::process::id(),
        };

        write_intent(dir.path(), &intent).unwrap();

        // Should find it (but pid is alive, so returns None)
        let found = check_stale_intent(dir.path()).unwrap();
        assert!(found.is_none()); // our own PID is alive

        clear_intent(dir.path()).unwrap();

        // Should find nothing after clear
        let found = check_stale_intent(dir.path()).unwrap();
        assert!(found.is_none());
    }

    #[test]
    fn test_stale_intent_dead_pid() {
        let dir = TempDir::new().unwrap();
        let intent = IntentLog {
            operation: Operation::Create {
                bench: "stale-bench".to_string(),
            },
            started: Utc::now(),
            pid: 999999999, // very unlikely to be a real PID
        };

        write_intent(dir.path(), &intent).unwrap();

        let found = check_stale_intent(dir.path()).unwrap();
        assert!(found.is_some());
    }

    #[test]
    fn test_clear_nonexistent() {
        let dir = TempDir::new().unwrap();
        // Should not error when intent file doesn't exist
        clear_intent(dir.path()).unwrap();
    }
}
