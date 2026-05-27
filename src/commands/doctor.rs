use crate::cli::OutputFormat;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::exec::{VmManager, VmState};
use crate::intent::{check_stale_intents, recover, IntentLog};
use crate::types::{JigMeta, CURRENT_SCHEMA};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// A suggested remedy: a human *intent* paired with the exact *command* that
/// serves it. Doctor never knows which intent the user has, so it offers the
/// menu rather than guessing.
#[derive(Clone)]
struct Tip {
    intent: String,
    command: String,
}

impl Tip {
    fn new(intent: impl Into<String>, command: impl Into<String>) -> Self {
        Tip {
            intent: intent.into(),
            command: command.into(),
        }
    }
}

/// What `doctor --fix` does for an issue.
enum Fix<'a> {
    /// An unambiguous repair. The closure performs it, returning the message to
    /// record under "fixed" on success, or a message describing the failure
    /// (the issue then stays unfixed) on error.
    Auto(Box<dyn FnOnce() -> Result<String, String> + 'a>),
    /// No safe automatic repair — the right action depends on the user's
    /// intent. Here the "fix" is to surface the tips: `--fix` prints the issue
    /// and its tips instead of acting.
    Tips,
}

/// The full remedy for one issue: how to describe it, the (intent, command)
/// tips to show, and what `--fix` does about it.
struct Remedy<'a> {
    description: String,
    tips: Vec<Tip>,
    fix: Fix<'a>,
}

/// Every distinct problem `doctor` can detect.
///
/// This enum is the single source of truth for the doctor's coverage. Each
/// variant is mapped — in one exhaustive `match` in [`Issue::remedy`] — to its
/// description, its tips, and its fix behaviour. Adding a detectable condition
/// is therefore a compile error until its message, tips, and fix are all
/// defined: there is no way to grow detection without also defining what to do
/// about it.
enum Issue {
    /// A `meta/*.toml` file that does not parse as [`JigMeta`].
    CorruptMeta { name: String, error: String },
    /// A `meta/*.toml` file that could not be read at all.
    UnreadableMeta { name: String, error: String },
    /// Metadata written by a newer jig (schema > [`CURRENT_SCHEMA`]). It parses,
    /// so the corrupt check misses it, but every real command rejects it.
    SchemaTooNew { name: String, found: u32 },
    /// `meta/<file>.toml` whose internal `jig.name` disagrees with the filename.
    NameMismatch { file: String, internal: String },
    /// A `data/<name>/` directory with no matching metadata.
    OrphanedData { name: String },
    /// A `meta/<name>.toml` with no matching data directory.
    OrphanedMeta { name: String },
    /// A mount symlink whose target no longer exists.
    BrokenSymlink { vm: String, target: PathBuf },
    /// A mount symlink pointing somewhere that is not a jig data directory.
    NonJigSymlink { vm: String, target: PathBuf },
    /// A non-symlink entry in the mount directory (which should hold only
    /// jig-managed symlinks).
    StrayMountEntry { name: String },
    /// More than one VM symlinked to the same jig (violates one-VM-per-jig).
    DuplicateAttachment { jig: String, vms: Vec<String> },
    /// A VM whose unit is in the failed state while still attached.
    VmFailed { vm: String, jig: String },
    /// A VM that is attached (symlink present) but not running.
    VmStale { vm: String, jig: String },
    /// A mount symlink that could not be read.
    UnreadableSymlink { vm: String, error: String },
    /// An intent log whose owning process is gone — an interrupted operation.
    StaleIntent { path: PathBuf, intent: IntentLog },
    /// The intent-log directory could not be scanned.
    UnreadableIntents { error: String },
    /// A lock file the current user cannot write (stale, wrong-owner lock).
    BadLockPerms { path: PathBuf },
}

impl Issue {
    /// Map this issue to its description, tips, and fix behaviour. This single
    /// exhaustive match is the doctor's lookup table.
    fn remedy<'a>(&'a self, config: &'a Config) -> Remedy<'a> {
        match self {
            Issue::CorruptMeta { name, error } => Remedy {
                description: format!("Corrupt metadata: meta/{name}.toml — {error}"),
                tips: vec![Tip::new(
                    format!("repair the file by hand (the jig's data at data/{name}/ is untouched)"),
                    format!("$EDITOR meta/{name}.toml"),
                )],
                fix: Fix::Tips,
            },

            Issue::UnreadableMeta { name, error } => Remedy {
                description: format!("Unreadable metadata: meta/{name}.toml — {error}"),
                tips: vec![Tip::new(
                    "check the file's permissions and ownership",
                    format!("ls -l meta/{name}.toml"),
                )],
                fix: Fix::Tips,
            },

            Issue::SchemaTooNew { name, found } => Remedy {
                description: format!(
                    "Metadata schema too new: meta/{name}.toml is schema {found}, \
                     but this jig supports {CURRENT_SCHEMA}"
                ),
                tips: vec![Tip::new(
                    format!(
                        "upgrade jig to a build that supports schema {found}; \
                         the current binary cannot safely read this jig"
                    ),
                    "jig --version",
                )],
                fix: Fix::Tips,
            },

            Issue::NameMismatch { file, internal } => Remedy {
                description: format!(
                    "Metadata name mismatch: meta/{file}.toml declares jig.name = \"{internal}\""
                ),
                tips: vec![
                    Tip::new(
                        "rename the file to match the declared name",
                        format!("mv meta/{file}.toml meta/{internal}.toml"),
                    ),
                    Tip::new(
                        "or edit jig.name to match the filename",
                        format!("$EDITOR meta/{file}.toml"),
                    ),
                ],
                fix: Fix::Tips,
            },

            Issue::OrphanedData { name } => Remedy {
                description: format!(
                    "Orphaned data directory: data/{name}/ (no matching metadata)"
                ),
                tips: vec![Tip::new(
                    format!("doctor --fix moves data/{name}/ to .trash/{name}/ (recoverable)"),
                    "jig doctor --fix",
                )],
                fix: Fix::Auto(Box::new(move || {
                    let trash_dir = config.root.join(".trash");
                    let _ = std::fs::create_dir_all(&trash_dir);
                    let src = config.root.join("data").join(name);
                    let dst = trash_dir.join(name);
                    match std::fs::rename(&src, &dst) {
                        Ok(()) => Ok(format!(
                            "Moved orphaned data directory data/{name}/ to .trash/{name}/"
                        )),
                        Err(e) => Err(format!(
                            "Orphaned data directory: data/{name}/ (failed to move: {e})"
                        )),
                    }
                })),
            },

            Issue::OrphanedMeta { name } => Remedy {
                description: format!(
                    "Orphaned metadata: meta/{name}.toml (no matching data directory)"
                ),
                tips: vec![Tip::new(
                    format!("doctor --fix deletes the dangling meta/{name}.toml"),
                    "jig doctor --fix",
                )],
                fix: Fix::Auto(Box::new(move || {
                    let meta_file = config.root.join("meta").join(format!("{name}.toml"));
                    match std::fs::remove_file(&meta_file) {
                        Ok(()) => Ok(format!("Removed orphaned metadata: meta/{name}.toml")),
                        Err(e) => Err(format!(
                            "Orphaned metadata: meta/{name}.toml (failed to remove: {e})"
                        )),
                    }
                })),
            },

            Issue::BrokenSymlink { vm, target } => Remedy {
                description: format!(
                    "Broken symlink: {vm} → {} (target missing)",
                    target.display()
                ),
                tips: vec![Tip::new(
                    format!("doctor --fix removes the dangling {vm} mount symlink"),
                    "jig doctor --fix",
                )],
                fix: Fix::Auto(Box::new(move || {
                    let path = config.mount_dir.join(vm);
                    match std::fs::remove_file(&path) {
                        Ok(()) => Ok(format!("Removed broken symlink: {vm} → {}", target.display())),
                        Err(e) => Err(format!(
                            "Broken symlink: {vm} → {} (failed to remove: {e})",
                            target.display()
                        )),
                    }
                })),
            },

            Issue::NonJigSymlink { vm, target } => Remedy {
                description: format!(
                    "Symlink {vm} points to non-jig directory: {}",
                    target.display()
                ),
                tips: vec![Tip::new(
                    "remove the foreign mount symlink if it is not needed",
                    format!("rm {}", config.mount_dir.join(vm).display()),
                )],
                fix: Fix::Tips,
            },

            Issue::StrayMountEntry { name } => Remedy {
                description: format!(
                    "Unexpected entry in mount dir: {name} \
                     (not a symlink; mount dir should hold only jig-managed symlinks)"
                ),
                tips: vec![Tip::new(
                    "remove it if it is not needed",
                    format!("rm -rf {}", config.mount_dir.join(name).display()),
                )],
                fix: Fix::Tips,
            },

            Issue::DuplicateAttachment { jig, vms } => Remedy {
                description: format!(
                    "Jig \"{jig}\" has multiple VMs attached: {} (a jig may have at most one VM)",
                    vms.join(", ")
                ),
                tips: vms
                    .iter()
                    .map(|vm| {
                        Tip::new(
                            format!("detach {vm} from \"{jig}\""),
                            format!("jig detach --vm {vm}"),
                        )
                    })
                    .collect(),
                fix: Fix::Tips,
            },

            Issue::VmFailed { vm, jig } => Remedy {
                description: format!("VM {vm} is in failed state (attached to jig \"{jig}\")"),
                tips: vec![
                    Tip::new(
                        "restart the VM and resume work on this jig",
                        format!("jig attach {jig} {vm}"),
                    ),
                    Tip::new(
                        "free the jig (stops the VM and removes the attachment)",
                        format!("jig detach {jig}"),
                    ),
                ],
                fix: Fix::Tips,
            },

            Issue::VmStale { vm, jig } => Remedy {
                description: format!(
                    "VM {vm} not running but symlink exists (stale attachment to jig \"{jig}\")"
                ),
                tips: vec![
                    Tip::new(
                        "restart the VM and resume work on this jig",
                        format!("jig attach {jig} {vm}"),
                    ),
                    Tip::new(
                        "free the jig (stops the VM and removes the attachment)",
                        format!("jig detach {jig}"),
                    ),
                ],
                fix: Fix::Tips,
            },

            Issue::UnreadableSymlink { vm, error } => Remedy {
                description: format!("Cannot read symlink {vm}: {error}"),
                tips: vec![Tip::new(
                    "check the mount entry's permissions",
                    format!("ls -l {}", config.mount_dir.join(vm).display()),
                )],
                fix: Fix::Tips,
            },

            Issue::StaleIntent { path, intent } => Remedy {
                description: format!(
                    "Stale intent log {} (PID {} no longer running): {:?}",
                    path.display(),
                    intent.pid,
                    intent.operation
                ),
                tips: vec![Tip::new(
                    "doctor --fix rolls back the interrupted operation",
                    "jig doctor --fix",
                )],
                fix: Fix::Auto(Box::new(move || {
                    match recover(&config.root, config, path, intent) {
                        Ok(()) => Ok(format!(
                            "Recovered stale intent (PID {}): {:?}",
                            intent.pid, intent.operation
                        )),
                        Err(e) => Err(format!(
                            "Stale intent log {} (PID {}, recovery failed: {e}): {:?}",
                            path.display(),
                            intent.pid,
                            intent.operation
                        )),
                    }
                })),
            },

            Issue::UnreadableIntents { error } => Remedy {
                description: format!("Cannot read intent logs: {error}"),
                tips: vec![Tip::new(
                    "check permissions on the jig root",
                    format!("ls -la {}", config.root.display()),
                )],
                fix: Fix::Tips,
            },

            Issue::BadLockPerms { path } => {
                let display = path
                    .strip_prefix(&config.root)
                    .unwrap_or(path)
                    .display()
                    .to_string();
                Remedy {
                    description: format!(
                        "Lock file with wrong permissions: {display} (not writable by current user)"
                    ),
                    tips: vec![Tip::new(
                        "doctor --fix removes the stale lock (flock auto-releases, so deleting it is safe)",
                        "jig doctor --fix",
                    )],
                    fix: Fix::Auto(Box::new(move || match std::fs::remove_file(path) {
                        Ok(()) => Ok(format!("Removed lock file with wrong permissions: {display}")),
                        Err(e) => Err(format!(
                            "Lock file with wrong permissions: {display} (failed to remove: {e})"
                        )),
                    })),
                }
            }
        }
    }
}

/// An issue as it is reported to the user: its description and the tips that
/// accompany it.
struct ReportedIssue {
    description: String,
    tips: Vec<Tip>,
}

struct DoctorOutput {
    issues: Vec<ReportedIssue>,
    fixed: Vec<String>,
}

impl CommandOutput for DoctorOutput {
    fn print_human(&self) {
        if self.issues.is_empty() && self.fixed.is_empty() {
            println!("All clear. No issues found.");
            return;
        }
        if !self.fixed.is_empty() {
            println!("Fixed {} issue(s):\n", self.fixed.len());
            for (i, fix) in self.fixed.iter().enumerate() {
                println!("  {}. {}", i + 1, fix);
            }
            if !self.issues.is_empty() {
                println!();
            }
        }
        if !self.issues.is_empty() {
            println!("Found {} unfixed issue(s):\n", self.issues.len());
            for (i, issue) in self.issues.iter().enumerate() {
                println!("  {}. {}", i + 1, issue.description);
                for tip in &issue.tips {
                    println!("       - {}", tip.intent);
                    println!("           {}", tip.command);
                }
            }
        }
    }

    fn to_json(&self) -> serde_json::Value {
        let issues: Vec<_> = self
            .issues
            .iter()
            .map(|issue| {
                serde_json::json!({
                    "description": issue.description,
                    "tips": issue.tips.iter().map(|t| serde_json::json!({
                        "intent": t.intent,
                        "command": t.command,
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        serde_json::json!({
            "issues": issues,
            "issue_count": self.issues.len(),
            "fixed": self.fixed,
            "fixed_count": self.fixed.len(),
        })
    }
}

pub fn run(config: &Config, fix: bool, format: &OutputFormat) -> Result<(), JigError> {
    // `doctor --fix` mutates on-disk state, so it takes the single global lock.
    // Plain `doctor` is read-only and stays lock-free.
    if fix {
        crate::commands::helpers::with_global_lock(config, || run_inner(config, fix, format))
    } else {
        run_inner(config, fix, format)
    }
}

fn run_inner(config: &Config, fix: bool, format: &OutputFormat) -> Result<(), JigError> {
    let issues = detect(config);

    let mut fixed: Vec<String> = Vec::new();
    let mut remaining: Vec<ReportedIssue> = Vec::new();

    for issue in &issues {
        let remedy = issue.remedy(config);
        match (fix, remedy.fix) {
            // --fix with an unambiguous repair: run it.
            (true, Fix::Auto(action)) => match action() {
                Ok(msg) => fixed.push(msg),
                Err(msg) => remaining.push(ReportedIssue {
                    description: msg,
                    tips: remedy.tips,
                }),
            },
            // --fix on an ambiguous issue: the "fix" is to print the tips.
            // Plain doctor: report every issue with its tips.
            (true, Fix::Tips) | (false, _) => remaining.push(ReportedIssue {
                description: remedy.description,
                tips: remedy.tips,
            }),
        }
    }

    let output = DoctorOutput {
        issues: remaining,
        fixed,
    };
    output.print(format);
    Ok(())
}

/// Scan the jig root and mount directory, returning every detected issue. This
/// is the single detection pass; deciding what to *do* with each issue is left
/// to [`Issue::remedy`].
fn detect(config: &Config) -> Vec<Issue> {
    let mut issues = Vec::new();
    let meta_dir = config.root.join("meta");
    let data_dir = config.root.join("data");

    // 1. Scan meta/: collect names and validate each file parses, carries a
    //    supported schema, and agrees with its filename.
    let mut meta_names: HashSet<String> = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(&meta_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("toml") {
                continue;
            }
            let stem = match path.file_stem().and_then(|s| s.to_str()) {
                Some(s) => s.to_string(),
                None => continue,
            };
            meta_names.insert(stem.clone());

            match std::fs::read_to_string(&path) {
                Ok(content) => match toml::from_str::<JigMeta>(&content) {
                    Ok(meta) => {
                        if meta.schema > CURRENT_SCHEMA {
                            issues.push(Issue::SchemaTooNew {
                                name: stem.clone(),
                                found: meta.schema,
                            });
                        }
                        if meta.jig.name != stem {
                            issues.push(Issue::NameMismatch {
                                file: stem.clone(),
                                internal: meta.jig.name.clone(),
                            });
                        }
                    }
                    Err(e) => issues.push(Issue::CorruptMeta {
                        name: stem.clone(),
                        error: e.to_string(),
                    }),
                },
                Err(e) => issues.push(Issue::UnreadableMeta {
                    name: stem.clone(),
                    error: e.to_string(),
                }),
            }
        }
    }

    // 2. Scan data/ for all directories.
    let mut data_names: HashSet<String> = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(&data_dir) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    data_names.insert(name.to_string());
                }
            }
        }
    }

    // 3. Orphaned data: data dirs with no metadata.
    for name in data_names.difference(&meta_names) {
        issues.push(Issue::OrphanedData { name: name.clone() });
    }

    // 4. Orphaned meta: metadata with no data directory.
    for name in meta_names.difference(&data_names) {
        issues.push(Issue::OrphanedMeta { name: name.clone() });
    }

    // 5. Scan mount_dir: validate each symlink and detect duplicate attachments.
    let mut jig_to_vms: HashMap<String, Vec<String>> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(&config.mount_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let vm_name = entry
                .file_name()
                .to_str()
                .unwrap_or("unknown")
                .to_string();

            if !path.is_symlink() {
                issues.push(Issue::StrayMountEntry { name: vm_name });
                continue;
            }

            let target = match std::fs::read_link(&path) {
                Ok(t) => t,
                Err(e) => {
                    issues.push(Issue::UnreadableSymlink {
                        vm: vm_name,
                        error: e.to_string(),
                    });
                    continue;
                }
            };

            if !target.exists() {
                issues.push(Issue::BrokenSymlink {
                    vm: vm_name,
                    target,
                });
                continue;
            }

            let jig_name = target.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !data_names.contains(jig_name) {
                issues.push(Issue::NonJigSymlink {
                    vm: vm_name,
                    target,
                });
                continue;
            }

            jig_to_vms
                .entry(jig_name.to_string())
                .or_default()
                .push(vm_name.clone());

            // Check the VM unit state. An error (e.g. no systemctl) is not an
            // issue — it just means we cannot tell, so we stay quiet.
            match config.vm_manager().state(&vm_name) {
                Ok(VmState::Active) => {}
                Ok(VmState::Failed) => issues.push(Issue::VmFailed {
                    vm: vm_name,
                    jig: jig_name.to_string(),
                }),
                Ok(VmState::Inactive) => issues.push(Issue::VmStale {
                    vm: vm_name,
                    jig: jig_name.to_string(),
                }),
                Err(_) => {}
            }
        }
    }
    // A jig pointed at by more than one VM violates one-VM-per-jig.
    for (jig, mut vms) in jig_to_vms {
        if vms.len() > 1 {
            vms.sort();
            issues.push(Issue::DuplicateAttachment { jig, vms });
        }
    }

    // 6. Stale intent logs from interrupted operations.
    match check_stale_intents(&config.root) {
        Ok(stale) => {
            for (path, intent) in stale {
                issues.push(Issue::StaleIntent { path, intent });
            }
        }
        Err(e) => issues.push(Issue::UnreadableIntents {
            error: e.to_string(),
        }),
    }

    // 7. Lock files the current user cannot write.
    let mut lock_paths = Vec::new();
    let global_lock = config.root.join(".lock");
    if global_lock.exists() {
        lock_paths.push(global_lock);
    }
    if let Ok(entries) = std::fs::read_dir(&meta_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("lock") {
                lock_paths.push(path);
            }
        }
    }
    for lock_path in lock_paths {
        let writable = std::fs::OpenOptions::new()
            .write(true)
            .open(&lock_path)
            .is_ok();
        if !writable {
            issues.push(Issue::BadLockPerms { path: lock_path });
        }
    }

    issues
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::OutputFormat;
    use crate::commands::helpers;
    use crate::types::{JigInfo, JigMeta, JigPaths, RepoSpec, CURRENT_SCHEMA};
    use chrono::Utc;
    use tempfile::TempDir;

    /// A config rooted at `root` with mounts at `mount`, both under `dir`.
    fn test_config(root: &std::path::Path, mount: &std::path::Path) -> Config {
        Config {
            root: root.to_path_buf(),
            mount_dir: mount.to_path_buf(),
            vmm: Default::default(),
        }
    }

    fn setup_jig(root: &std::path::Path, name: &str) {
        let paths = JigPaths::new(root, name);
        paths.create_dirs().unwrap();
        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: name.to_string(),
                description: None,
                created: Utc::now(),
                last_active: Some(Utc::now()),
                last_merged: None,
            },
            repos: vec![RepoSpec {
                name: "repo".to_string(),
                source: "/tmp/repo".to_string(),
                writable: true,
            }],
        };
        helpers::write_meta(root, name, &meta).unwrap();
    }

    /// True if `issues` contains a variant matching `pred`.
    fn has(issues: &[Issue], pred: impl Fn(&Issue) -> bool) -> bool {
        issues.iter().any(pred)
    }

    #[test]
    fn test_doctor_healthy_state() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();
        let config = test_config(&root, &mount);

        setup_jig(&root, "healthy");

        assert!(detect(&config).is_empty(), "healthy jig should be clean");
        run(&config, false, &OutputFormat::Human).unwrap();
    }

    #[test]
    fn test_doctor_detects_orphaned_data() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data/orphan")).unwrap();
        let config = test_config(&root, &mount);

        assert!(has(&detect(&config), |i| matches!(
            i,
            Issue::OrphanedData { name } if name == "orphan"
        )));

        // --fix moves it to .trash
        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(!root.join("data/orphan").exists());
        assert!(root.join(".trash/orphan").exists());
    }

    #[test]
    fn test_doctor_detects_orphaned_meta() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: "ghost".to_string(),
                description: None,
                created: Utc::now(),
                last_active: None,
                last_merged: None,
            },
            repos: vec![],
        };
        let content = toml::to_string(&meta).unwrap();
        std::fs::write(root.join("meta/ghost.toml"), &content).unwrap();
        let config = test_config(&root, &mount);

        assert!(has(&detect(&config), |i| matches!(
            i,
            Issue::OrphanedMeta { name } if name == "ghost"
        )));

        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(!root.join("meta/ghost.toml").exists());
    }

    #[test]
    fn test_doctor_detects_broken_symlink() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::create_dir_all(&mount).unwrap();

        std::os::unix::fs::symlink(root.join("data/nonexistent"), mount.join("vm-broken"))
            .unwrap();
        let config = test_config(&root, &mount);

        assert!(has(&detect(&config), |i| matches!(
            i,
            Issue::BrokenSymlink { vm, .. } if vm == "vm-broken"
        )));

        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(!mount.join("vm-broken").exists());
    }

    #[test]
    fn test_doctor_detects_schema_too_new() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data/future")).unwrap();

        let mut meta = JigMeta {
            schema: CURRENT_SCHEMA + 5,
            jig: JigInfo {
                name: "future".to_string(),
                description: None,
                created: Utc::now(),
                last_active: None,
                last_merged: None,
            },
            repos: vec![],
        };
        meta.schema = CURRENT_SCHEMA + 5;
        // Write directly to bypass write_meta's schema stamping.
        std::fs::write(
            root.join("meta/future.toml"),
            toml::to_string(&meta).unwrap(),
        )
        .unwrap();
        let config = test_config(&root, &mount);

        assert!(
            has(&detect(&config), |i| matches!(
                i,
                Issue::SchemaTooNew { name, found } if name == "future" && *found == CURRENT_SCHEMA + 5
            )),
            "a too-new schema must be detected, not pass as healthy"
        );
    }

    #[test]
    fn test_doctor_detects_name_mismatch() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data/onfile")).unwrap();

        let meta = JigMeta {
            schema: CURRENT_SCHEMA,
            jig: JigInfo {
                name: "internal-name".to_string(), // disagrees with filename
                description: None,
                created: Utc::now(),
                last_active: None,
                last_merged: None,
            },
            repos: vec![],
        };
        std::fs::write(
            root.join("meta/onfile.toml"),
            toml::to_string(&meta).unwrap(),
        )
        .unwrap();
        let config = test_config(&root, &mount);

        assert!(has(&detect(&config), |i| matches!(
            i,
            Issue::NameMismatch { file, internal }
                if file == "onfile" && internal == "internal-name"
        )));
    }

    #[test]
    fn test_doctor_detects_duplicate_attachment() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&mount).unwrap();
        setup_jig(&root, "shared");

        let data_dir = root.join("data/shared");
        std::os::unix::fs::symlink(&data_dir, mount.join("vm-1")).unwrap();
        std::os::unix::fs::symlink(&data_dir, mount.join("vm-2")).unwrap();
        let config = test_config(&root, &mount);

        assert!(has(&detect(&config), |i| matches!(
            i,
            Issue::DuplicateAttachment { jig, vms }
                if jig == "shared" && vms.len() == 2
        )));
    }

    #[test]
    fn test_doctor_detects_stray_mount_entry() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(mount.join("not-a-link"), "").unwrap();
        let config = test_config(&root, &mount);

        assert!(has(&detect(&config), |i| matches!(
            i,
            Issue::StrayMountEntry { name } if name == "not-a-link"
        )));
    }

    #[test]
    fn test_ambiguous_fix_prints_tips_without_mutating() {
        // A stale-VM-style ambiguous issue: --fix must not delete anything; it
        // reports the issue with its tips instead.
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(mount.join("not-a-link"), "stray").unwrap();
        let config = test_config(&root, &mount);

        // Stray entries are ambiguous (Fix::Tips), so --fix must not remove them.
        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(
            mount.join("not-a-link").exists(),
            "ambiguous issue must not be auto-deleted by --fix"
        );

        // The remedy carries tips so the user knows what to do.
        let issues = detect(&config);
        let stray = issues
            .iter()
            .find(|i| matches!(i, Issue::StrayMountEntry { .. }))
            .unwrap();
        let remedy = stray.remedy(&config);
        assert!(matches!(remedy.fix, Fix::Tips));
        assert!(!remedy.tips.is_empty(), "ambiguous issues must offer tips");
    }

    #[test]
    fn test_vm_stale_remedy_names_both_commands() {
        // The remedy for a stale attachment must offer both resume and detach.
        let issue = Issue::VmStale {
            vm: "vm-3".to_string(),
            jig: "auth-fix".to_string(),
        };
        let dir = TempDir::new().unwrap();
        let config = test_config(&dir.path().join("root"), &dir.path().join("mount"));
        let remedy = issue.remedy(&config);

        assert!(matches!(remedy.fix, Fix::Tips), "stale VM is hint-only");
        let commands: Vec<&str> = remedy.tips.iter().map(|t| t.command.as_str()).collect();
        assert!(commands.contains(&"jig attach auth-fix vm-3"));
        assert!(commands.contains(&"jig detach auth-fix"));
    }

    #[test]
    fn test_doctor_detects_bad_lock_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        let lock_path = root.join("meta/test.lock");
        std::fs::write(&lock_path, "").unwrap();
        std::fs::set_permissions(&lock_path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let config = test_config(&root, &mount);

        assert!(has(&detect(&config), |i| matches!(i, Issue::BadLockPerms { .. })));

        run(&config, false, &OutputFormat::Human).unwrap();
        assert!(lock_path.exists(), "lock file should still exist without --fix");

        run(&config, true, &OutputFormat::Human).unwrap();
        assert!(!lock_path.exists(), "lock file should be removed with --fix");
    }

    #[test]
    fn test_doctor_detects_stale_intent() {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("root");
        let mount = dir.path().join("mount");
        std::fs::create_dir_all(root.join("meta")).unwrap();
        std::fs::create_dir_all(root.join("data")).unwrap();

        let intent = crate::intent::IntentLog {
            operation: crate::intent::Operation::Create {
                jig: "crashed".to_string(),
            },
            started: Utc::now(),
            pid: 999999999,
        };
        crate::intent::write_intent(&root, &intent).unwrap();
        let config = test_config(&root, &mount);

        assert!(has(&detect(&config), |i| matches!(i, Issue::StaleIntent { .. })));

        run(&config, true, &OutputFormat::Human).unwrap();
        let stale = crate::intent::check_stale_intents(&root).unwrap();
        assert!(stale.is_empty());
    }
}
