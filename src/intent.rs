use crate::config::Config;
use crate::error::JigError;
use crate::exec::VmManager;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const INTENT_PREFIX: &str = ".intent.";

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
        jig: String,
        vm: String,
        phase: AttachPhase,
    },
    Detach {
        jig: String,
        vm: String,
        phase: DetachPhase,
    },
    Create {
        jig: String,
    },
    Destroy {
        jig: String,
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

/// Write a per-operation intent file. Returns the path so callers can pass it
/// to `clear_intent` on success.
pub fn write_intent(root: &Path, intent: &IntentLog) -> Result<PathBuf, JigError> {
    let filename = intent_filename(&intent.operation, intent.pid);
    let path = root.join(&filename);
    let content = toml::to_string(intent).map_err(|e| JigError::TomlSerialize {
        context: "serializing intent log".to_string(),
        source: e,
    })?;
    crate::fs::atomic_write_file(&path, content.as_bytes())?;
    Ok(path)
}

/// Remove a specific intent file after a successful operation.
pub fn clear_intent(path: &Path) -> Result<(), JigError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(JigError::Io {
            context: format!("clearing intent log {}", path.display()),
            source: e,
        }),
    }
}

/// Scan for stale intent files on startup. Returns all intent files whose
/// owning PID is no longer alive.
pub fn check_stale_intents(root: &Path) -> Result<Vec<(PathBuf, IntentLog)>, JigError> {
    let mut stale = Vec::new();
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(stale),
        Err(e) => {
            return Err(JigError::Io {
                context: format!("reading directory {}", root.display()),
                source: e,
            })
        }
    };

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let name = entry.file_name();
        let name_str = match name.to_str() {
            Some(s) => s,
            None => continue,
        };
        if !name_str.starts_with(INTENT_PREFIX) {
            continue;
        }
        let path = entry.path();
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let intent: IntentLog = match toml::from_str(&content) {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!(path = %path.display(), error = %e, "corrupt intent file");
                continue;
            }
        };
        // Treat as stale if PID is dead, OR if intent is >24h old
        // (guards against PID reuse on long-running systems)
        let age_hours = (Utc::now() - intent.started).num_hours();
        if !process_alive(intent.pid) || age_hours >= 24 {
            stale.push((path, intent));
        }
    }
    Ok(stale)
}

/// Recover from a stale intent, then remove the intent file.
pub fn recover(
    root: &Path,
    config: &Config,
    intent_path: &Path,
    intent: &IntentLog,
) -> Result<(), JigError> {
    match &intent.operation {
        Operation::Attach {
            jig,
            vm,
            phase: AttachPhase::SymlinkUpdated,
        } => {
            let link = config.mount_dir.join(vm);
            let _ = std::fs::remove_file(&link);
            tracing::warn!(
                jig,
                vm,
                "Recovered from interrupted attach: removed stale symlink"
            );
        }
        Operation::Attach {
            jig,
            vm,
            phase: AttachPhase::VmStarted,
        } => {
            // VM was started, try to stop it and remove symlink
            let _ = config.vm_manager().stop(vm);
            let link = config.mount_dir.join(vm);
            let _ = std::fs::remove_file(&link);
            tracing::warn!(
                jig,
                vm,
                "Recovered from interrupted attach: stopped VM and removed symlink"
            );
        }
        Operation::Detach {
            jig: _,
            vm,
            phase: DetachPhase::VmStopped,
        } => {
            let link = config.mount_dir.join(vm);
            let _ = std::fs::remove_file(&link);
            tracing::warn!(vm, "Recovered from interrupted detach: removed stale symlink");
        }
        Operation::Create { jig } => {
            // Partial create — RollbackGuard should have handled this, but clean up if not
            let data_dir = root.join("data").join(jig);
            let meta_file = root.join("meta").join(format!("{jig}.toml"));
            let _ = std::fs::remove_dir_all(&data_dir);
            let _ = std::fs::remove_file(&meta_file);
            tracing::warn!(jig, "Recovered from interrupted create: cleaned up partial state");
        }
        Operation::Destroy { jig } => {
            // Partial destroy — data may be partially removed. Finish it.
            let data_dir = root.join("data").join(jig);
            let meta_file = root.join("meta").join(format!("{jig}.toml"));
            let _ = std::fs::remove_dir_all(&data_dir);
            let _ = std::fs::remove_file(&meta_file);
            tracing::warn!(jig, "Recovered from interrupted destroy: finished cleanup");
        }
    }
    clear_intent(intent_path)?;
    Ok(())
}

impl Operation {
    /// Return the jig name associated with this operation (for lock acquisition).
    pub fn jig_name(&self) -> &str {
        match self {
            Operation::Attach { jig, .. } => jig,
            Operation::Detach { jig, .. } => jig,
            Operation::Create { jig } => jig,
            Operation::Destroy { jig } => jig,
        }
    }
}

fn intent_filename(op: &Operation, pid: u32) -> String {
    let tag = match op {
        Operation::Attach { jig, vm, .. } => format!("attach-{jig}-{vm}"),
        Operation::Detach { jig, vm, .. } => format!("detach-{jig}-{vm}"),
        Operation::Create { jig } => format!("create-{jig}"),
        Operation::Destroy { jig } => format!("destroy-{jig}"),
    };
    format!("{INTENT_PREFIX}{tag}.{pid}")
}

fn process_alive(pid: u32) -> bool {
    let raw = match i32::try_from(pid) {
        Ok(v) => v,
        Err(_) => return false,
    };
    // signal 0 checks if process exists without sending a signal
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(raw),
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
                jig: "test-jig".to_string(),
                vm: "vm-1".to_string(),
                phase: AttachPhase::SymlinkUpdated,
            },
            started: Utc::now(),
            pid: std::process::id(),
        };

        let path = write_intent(dir.path(), &intent).unwrap();

        // Should find it (but pid is alive, so returns empty)
        let found = check_stale_intents(dir.path()).unwrap();
        assert!(found.is_empty()); // our own PID is alive

        clear_intent(&path).unwrap();

        // Should find nothing after clear
        let found = check_stale_intents(dir.path()).unwrap();
        assert!(found.is_empty());
    }

    #[test]
    fn test_stale_intent_dead_pid() {
        let dir = TempDir::new().unwrap();
        let intent = IntentLog {
            operation: Operation::Create {
                jig: "stale-jig".to_string(),
            },
            started: Utc::now(),
            pid: 999999999, // very unlikely to be a real PID
        };

        write_intent(dir.path(), &intent).unwrap();

        let found = check_stale_intents(dir.path()).unwrap();
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn test_clear_nonexistent() {
        let dir = TempDir::new().unwrap();
        let fake_path = dir.path().join(".intent.create-foo.12345");
        // Should not error when intent file doesn't exist
        clear_intent(&fake_path).unwrap();
    }

    #[test]
    fn test_jig_name_all_variants() {
        let cases = vec![
            (
                Operation::Attach {
                    jig: "j1".to_string(),
                    vm: "vm-1".to_string(),
                    phase: AttachPhase::SymlinkUpdated,
                },
                "j1",
            ),
            (
                Operation::Detach {
                    jig: "j2".to_string(),
                    vm: "vm-2".to_string(),
                    phase: DetachPhase::VmStopped,
                },
                "j2",
            ),
            (
                Operation::Create {
                    jig: "j3".to_string(),
                },
                "j3",
            ),
            (
                Operation::Destroy {
                    jig: "j4".to_string(),
                },
                "j4",
            ),
        ];
        for (op, expected) in cases {
            assert_eq!(op.jig_name(), expected);
        }
    }

    #[test]
    fn test_multiple_intents() {
        let dir = TempDir::new().unwrap();

        let intent1 = IntentLog {
            operation: Operation::Create {
                jig: "jig-a".to_string(),
            },
            started: Utc::now(),
            pid: 999999998,
        };
        let intent2 = IntentLog {
            operation: Operation::Destroy {
                jig: "jig-b".to_string(),
            },
            started: Utc::now(),
            pid: 999999999,
        };

        write_intent(dir.path(), &intent1).unwrap();
        write_intent(dir.path(), &intent2).unwrap();

        let found = check_stale_intents(dir.path()).unwrap();
        assert_eq!(found.len(), 2);
    }
}
