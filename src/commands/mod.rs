pub mod attach;
pub mod completions;
pub mod create;
pub mod destroy;
pub mod detach;
pub mod doctor;
pub mod fork;
pub mod list;
pub mod merge;
pub mod progress;
pub mod status;
pub mod sync;

use crate::cli::OutputFormat;

/// Trait for command output that can be rendered as human or JSON.
pub trait CommandOutput {
    fn print(&self, format: &OutputFormat) {
        match format {
            OutputFormat::Human => self.print_human(),
            OutputFormat::Json => {
                let json = serde_json::to_string_pretty(&self.to_json()).unwrap();
                println!("{json}");
            }
        }
    }
    fn print_human(&self);
    fn to_json(&self) -> serde_json::Value;
}

/// Helpers shared across commands.
pub mod helpers {
    use crate::config::Config;
    use crate::error::JigError;
    use crate::lock::{self, FileLock};
    use crate::types::{JigMeta, JigPaths, CURRENT_SCHEMA};
    use std::collections::HashMap;
    use std::path::Path;

    /// Acquire the single global lock (`<root>/.lock`, exclusive, non-blocking)
    /// and run `f` while it is held. Every mutating command routes through this
    /// so they all serialize on the one lock. Creates the root directory first
    /// (the lock file lives directly under it) and fails fast with
    /// `JigError::LockContention` (exit code 2) when the lock is already held.
    pub fn with_global_lock<T>(
        config: &Config,
        f: impl FnOnce() -> Result<T, JigError>,
    ) -> Result<T, JigError> {
        std::fs::create_dir_all(&config.root).map_err(|e| JigError::Io {
            context: format!("creating root directory {}", config.root.display()),
            source: e,
        })?;
        let lock_path = lock::global_lock_path(&config.root);
        let _global_lock = FileLock::try_acquire(&lock_path)?;
        f()
    }

    /// Read and validate a jig's metadata.
    pub fn read_meta(root: &Path, name: &str) -> Result<JigMeta, JigError> {
        let paths = JigPaths::new(root, name);
        if !paths.meta_file.exists() {
            let available = list_jig_names(root)?;
            return Err(JigError::JigNotFound {
                name: name.to_string(),
                available: if available.is_empty() {
                    "(none)".to_string()
                } else {
                    available.join(", ")
                },
            });
        }
        let content =
            std::fs::read_to_string(&paths.meta_file).map_err(|e| JigError::Io {
                context: format!("reading metadata for jig \"{}\"", name),
                source: e,
            })?;
        let meta: JigMeta = toml::from_str(&content).map_err(|e| JigError::TomlParse {
            context: format!("parsing metadata for jig \"{}\"", name),
            source: e,
        })?;
        if meta.schema > CURRENT_SCHEMA {
            return Err(JigError::UnsupportedSchema {
                name: name.to_string(),
                found: meta.schema,
                supported: CURRENT_SCHEMA,
            });
        }
        Ok(meta)
    }

    /// Write metadata to disk.
    ///
    /// The written file is always stamped at [`CURRENT_SCHEMA`] regardless of
    /// the schema the caller read it at. This "upgrade on write" keeps the
    /// invariant that any metadata this binary produces is current, so a jig
    /// created under an older schema is migrated forward the first time it is
    /// touched (e.g. by `merge` or `fork`) rather than being rewritten in a
    /// stale format that older tools could still misread.
    pub fn write_meta(root: &Path, name: &str, meta: &JigMeta) -> Result<(), JigError> {
        let paths = JigPaths::new(root, name);
        let meta_dir = paths.meta_file.parent().unwrap();
        std::fs::create_dir_all(meta_dir).map_err(|e| JigError::Io {
            context: format!("creating meta directory {}", meta_dir.display()),
            source: e,
        })?;
        let mut meta = meta.clone();
        meta.schema = CURRENT_SCHEMA;
        let content = toml::to_string(&meta).map_err(|e| JigError::TomlSerialize {
            context: format!("serializing metadata for jig \"{}\"", name),
            source: e,
        })?;
        crate::fs::atomic_write_file(&paths.meta_file, content.as_bytes())?;
        Ok(())
    }

    /// List all jig names by scanning meta/ directory.
    pub fn list_jig_names(root: &Path) -> Result<Vec<String>, JigError> {
        let meta_dir = root.join("meta");
        if !meta_dir.exists() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        let entries = std::fs::read_dir(&meta_dir).map_err(|e| JigError::Io {
            context: format!("reading meta directory {}", meta_dir.display()),
            source: e,
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| JigError::Io {
                context: "reading meta directory entry".to_string(),
                source: e,
            })?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    names.push(stem.to_string());
                }
            }
        }
        names.sort();
        Ok(names)
    }

    /// Scan mount_dir symlinks to build a jig→vm mapping.
    ///
    /// Only trusts symlinks whose targets are absolute paths inside
    /// `<root>/data/`. Stray or external symlinks are logged and ignored.
    pub fn scan_vm_attachments(config: &Config) -> Result<HashMap<String, String>, JigError> {
        let mut map = HashMap::new(); // jig data dir basename → vm name
        if !config.mount_dir.exists() {
            return Ok(map);
        }
        let data_prefix = config.root.join("data");
        let entries = std::fs::read_dir(&config.mount_dir).map_err(|e| JigError::Io {
            context: format!("reading mount directory {}", config.mount_dir.display()),
            source: e,
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| JigError::Io {
                context: "reading mount directory entry".to_string(),
                source: e,
            })?;
            let path = entry.path();
            if !path.is_symlink() {
                continue;
            }
            let target = match std::fs::read_link(&path) {
                Ok(t) => t,
                Err(_) => continue,
            };
            // Only accept absolute targets inside our data directory
            if !target.is_absolute() || !target.starts_with(&data_prefix) {
                tracing::warn!(
                    link = %path.display(),
                    target = %target.display(),
                    "ignoring mount symlink with target outside jig data directory"
                );
                continue;
            }
            if let Some(jig_name) = target.file_name().and_then(|n| n.to_str()) {
                if let Some(vm_name) = path.file_name().and_then(|n| n.to_str()) {
                    map.insert(jig_name.to_string(), vm_name.to_string());
                }
            }
        }
        Ok(map)
    }

    /// Find which VM is attached to a given jig.
    pub fn find_vm_for_jig(
        config: &Config,
        jig_name: &str,
    ) -> Result<Option<String>, JigError> {
        let attachments = scan_vm_attachments(config)?;
        Ok(attachments.get(jig_name).cloned())
    }

    /// Find which jig a given VM is attached to.
    pub fn find_jig_for_vm(
        config: &Config,
        vm_name: &str,
    ) -> Result<Option<String>, JigError> {
        if !config.mount_dir.exists() {
            return Ok(None);
        }
        let link = config.mount_dir.join(vm_name);
        if !link.is_symlink() {
            return Ok(None);
        }
        let target = std::fs::read_link(&link).map_err(|e| JigError::Io {
            context: format!("reading symlink {}", link.display()),
            source: e,
        })?;
        Ok(target.file_name().and_then(|n| n.to_str()).map(String::from))
    }

    /// Run a closure with a temporary git remote, ensuring cleanup even on error.
    /// The closure receives the remote name and can run git operations against it.
    pub fn with_temp_remote<T>(
        repo: &std::path::Path,
        remote_url: &str,
        prefix: &str,
        f: impl FnOnce(&str) -> Result<T, JigError>,
    ) -> Result<T, JigError> {
        let remote_name = format!("{prefix}-{}", std::process::id());
        // PIDs recycle: a prior run that crashed between add and remove can
        // leave a same-named remote that would make `add_remote` fail. Clear any
        // residue first (best-effort; absent remote is not an error worth
        // surfacing).
        let _ = crate::exec::git::remove_remote(repo, &remote_name);
        crate::exec::git::add_remote(repo, &remote_name, remote_url)?;
        let result = f(&remote_name);
        if let Err(e) = crate::exec::git::remove_remote(repo, &remote_name) {
            tracing::warn!(error = %e, "failed to remove temp remote");
        }
        result
    }

    /// Like [`with_temp_remote`], but adds, fetches, and removes the remote
    /// through jj. The closure receives the remote name with the source's
    /// bookmarks already fetched and visible to jj as `<bookmark>@<remote>`.
    ///
    /// Use this (not `with_temp_remote` + `jj git import`) when the closure
    /// needs the source's bookmarks visible to jj: `jj git remote remove`
    /// forgets the fetched remote-tracking bookmarks on cleanup, so the check
    /// leaves no residue in jj's view. Caller must have established jj is
    /// available (e.g. via a successful `jj git export`). Cleanup runs even if
    /// the closure errors.
    pub fn with_temp_jj_remote<T>(
        repo: &std::path::Path,
        remote_url: &str,
        prefix: &str,
        f: impl FnOnce(&str) -> Result<T, JigError>,
    ) -> Result<T, JigError> {
        let remote_name = format!("{prefix}-{}", std::process::id());
        // PIDs recycle: clear any same-named remote left by a crashed prior run
        // before adding (best-effort; absent remote is not a meaningful error).
        let _ = crate::exec::jj::git_remote_remove(repo, &remote_name);
        crate::exec::jj::git_remote_add(repo, &remote_name, remote_url)?;
        let result =
            crate::exec::jj::git_fetch_remote(repo, &remote_name).and_then(|()| f(&remote_name));
        if let Err(e) = crate::exec::jj::git_remote_remove(repo, &remote_name) {
            tracing::warn!(error = %e, "failed to remove temp jj remote");
        }
        result
    }

    /// Resolve which writable repo to use for merge/sync.
    /// If --repo is given, use that. Otherwise auto-select if there's exactly one writable repo.
    pub fn resolve_writable_repo(
        meta: &JigMeta,
        repo_flag: Option<&str>,
        command: &str,
    ) -> Result<crate::types::RepoSpec, JigError> {
        let writable_repos: Vec<_> = meta.repos.iter().filter(|r| r.writable).collect();

        if let Some(name) = repo_flag {
            if let Some(repo) = writable_repos.iter().find(|r| r.name == name) {
                return Ok((*repo).clone());
            }
            let available: Vec<_> = writable_repos.iter().map(|r| r.name.as_str()).collect();
            return Err(JigError::JigNotFound {
                name: name.to_string(),
                available: available.join(", "),
            });
        }

        match writable_repos.len() {
            0 => Err(JigError::Command {
                context: format!("jig {command} {}", meta.jig.name),
                detail: "No writable repos in this jig".to_string(),
            }),
            1 => Ok(writable_repos[0].clone()),
            _ => {
                let names: Vec<_> = writable_repos.iter().map(|r| r.name.as_str()).collect();
                Err(JigError::AmbiguousRepo {
                    jig: meta.jig.name.clone(),
                    repos: names.join(", "),
                    command: command.to_string(),
                })
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::types::{JigInfo, JigMeta, RepoSpec, CURRENT_SCHEMA};
        use chrono::Utc;
        use tempfile::TempDir;

        fn make_meta(name: &str, repos: Vec<RepoSpec>) -> JigMeta {
            JigMeta {
                schema: CURRENT_SCHEMA,
                jig: JigInfo {
                    name: name.to_string(),
                    description: None,
                    created: Utc::now(),
                    last_active: Some(Utc::now()),
                    last_merged: None,
                },
                repos,
            }
        }

        #[test]
        fn test_write_read_meta_roundtrip() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            std::fs::create_dir_all(root.join("meta")).unwrap();

            let meta = make_meta(
                "roundtrip",
                vec![RepoSpec {
                    name: "my-repo".to_string(),
                    source: "/tmp/repo".to_string(),
                    writable: true,
                }],
            );

            write_meta(root, "roundtrip", &meta).unwrap();
            let loaded = read_meta(root, "roundtrip").unwrap();

            assert_eq!(loaded.jig.name, "roundtrip");
            assert_eq!(loaded.repos.len(), 1);
            assert_eq!(loaded.repos[0].name, "my-repo");
            assert!(loaded.repos[0].writable);
        }

        #[test]
        fn test_write_meta_upgrades_schema() {
            // A jig read at an older schema must be stamped forward to
            // CURRENT_SCHEMA when rewritten (e.g. by merge/fork), so older
            // tools reject it cleanly rather than misreading a stale format.
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            std::fs::create_dir_all(root.join("meta")).unwrap();

            let mut meta = make_meta("legacy", vec![]);
            meta.schema = 1;
            write_meta(root, "legacy", &meta).unwrap();

            let loaded = read_meta(root, "legacy").unwrap();
            assert_eq!(loaded.schema, CURRENT_SCHEMA);
        }

        #[test]
        fn test_read_meta_not_found() {
            let dir = TempDir::new().unwrap();
            let result = read_meta(dir.path(), "nonexistent");
            match result {
                Err(JigError::JigNotFound { name, .. }) => {
                    assert_eq!(name, "nonexistent");
                }
                other => panic!("expected JigNotFound, got {:?}", other),
            }
        }

        #[test]
        fn test_read_meta_unsupported_schema() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            std::fs::create_dir_all(root.join("meta")).unwrap();

            let mut meta = make_meta("future", vec![]);
            meta.schema = CURRENT_SCHEMA + 1;
            // Write directly to bypass write_meta's schema check
            let content = toml::to_string(&meta).unwrap();
            std::fs::write(root.join("meta/future.toml"), &content).unwrap();

            match read_meta(root, "future") {
                Err(JigError::UnsupportedSchema {
                    name,
                    found,
                    supported,
                }) => {
                    assert_eq!(name, "future");
                    assert_eq!(found, CURRENT_SCHEMA + 1);
                    assert_eq!(supported, CURRENT_SCHEMA);
                }
                other => panic!("expected UnsupportedSchema, got {:?}", other),
            }
        }

        #[test]
        fn test_list_jig_names_empty() {
            let dir = TempDir::new().unwrap();
            let names = list_jig_names(dir.path()).unwrap();
            assert!(names.is_empty());
        }

        #[test]
        fn test_list_jig_names_sorted() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();

            for name in &["charlie", "alpha", "bravo"] {
                let meta = make_meta(name, vec![]);
                write_meta(root, name, &meta).unwrap();
            }

            let names = list_jig_names(root).unwrap();
            assert_eq!(names, vec!["alpha", "bravo", "charlie"]);
        }

        #[test]
        fn test_scan_vm_attachments() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            let mount = dir.path().join("mount");
            std::fs::create_dir_all(&mount).unwrap();

            let config = Config {
                root: root.to_owned(),
                mount_dir: mount.clone(),
                vmm: Default::default(),
            };

            // Create a symlink: mount/vm-1 -> data/jig-a
            let data_dir = root.join("data/jig-a");
            std::fs::create_dir_all(&data_dir).unwrap();
            std::os::unix::fs::symlink(&data_dir, mount.join("vm-1")).unwrap();

            let map = scan_vm_attachments(&config).unwrap();
            assert_eq!(map.get("jig-a"), Some(&"vm-1".to_string()));
        }

        #[test]
        fn test_find_vm_for_jig() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            let mount = dir.path().join("mount");
            std::fs::create_dir_all(&mount).unwrap();

            let config = Config {
                root: root.to_owned(),
                mount_dir: mount.clone(),
                vmm: Default::default(),
            };

            // No attachments
            assert_eq!(find_vm_for_jig(&config, "jig-a").unwrap(), None);

            // Add attachment
            let data_dir = root.join("data/jig-a");
            std::fs::create_dir_all(&data_dir).unwrap();
            std::os::unix::fs::symlink(&data_dir, mount.join("vm-1")).unwrap();

            assert_eq!(
                find_vm_for_jig(&config, "jig-a").unwrap(),
                Some("vm-1".to_string())
            );
        }

        #[test]
        fn test_find_jig_for_vm() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            let mount = dir.path().join("mount");
            std::fs::create_dir_all(&mount).unwrap();

            let config = Config {
                root: root.to_owned(),
                mount_dir: mount.clone(),
                vmm: Default::default(),
            };

            // No attachment
            assert_eq!(find_jig_for_vm(&config, "vm-1").unwrap(), None);

            // Add attachment
            let data_dir = root.join("data/jig-a");
            std::fs::create_dir_all(&data_dir).unwrap();
            std::os::unix::fs::symlink(&data_dir, mount.join("vm-1")).unwrap();

            assert_eq!(
                find_jig_for_vm(&config, "vm-1").unwrap(),
                Some("jig-a".to_string())
            );
        }

        #[test]
        fn test_scan_vm_attachments_ignores_invalid_targets() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            let mount = dir.path().join("mount");
            std::fs::create_dir_all(&mount).unwrap();

            let config = Config {
                root: root.to_owned(),
                mount_dir: mount.clone(),
                vmm: Default::default(),
            };

            // Valid symlink: mount/vm-1 -> root/data/jig-a (absolute, inside data/)
            let data_dir = root.join("data/jig-a");
            std::fs::create_dir_all(&data_dir).unwrap();
            std::os::unix::fs::symlink(&data_dir, mount.join("vm-1")).unwrap();

            // Invalid: target outside data dir
            std::os::unix::fs::symlink("/tmp/random/foo", mount.join("vm-2")).unwrap();

            // Invalid: relative target
            std::os::unix::fs::symlink("../data/jig-b", mount.join("vm-3")).unwrap();

            // Invalid: dangling symlink (absolute but outside data/)
            std::os::unix::fs::symlink("/nonexistent/path", mount.join("vm-4")).unwrap();

            // Not a symlink (regular file, should be ignored)
            std::fs::write(mount.join("not-a-link"), "").unwrap();

            let map = scan_vm_attachments(&config).unwrap();
            assert_eq!(map.len(), 1);
            assert_eq!(map.get("jig-a"), Some(&"vm-1".to_string()));
        }

        #[test]
        fn test_resolve_writable_repo_auto_select() {
            let meta = make_meta(
                "test",
                vec![
                    RepoSpec {
                        name: "main".to_string(),
                        source: "/tmp/main".to_string(),
                        writable: true,
                    },
                    RepoSpec {
                        name: "deps".to_string(),
                        source: "/tmp/deps".to_string(),
                        writable: false,
                    },
                ],
            );

            let repo = resolve_writable_repo(&meta, None, "merge").unwrap();
            assert_eq!(repo.name, "main");
        }

        #[test]
        fn test_resolve_writable_repo_ambiguous() {
            let meta = make_meta(
                "test",
                vec![
                    RepoSpec {
                        name: "a".to_string(),
                        source: "/tmp/a".to_string(),
                        writable: true,
                    },
                    RepoSpec {
                        name: "b".to_string(),
                        source: "/tmp/b".to_string(),
                        writable: true,
                    },
                ],
            );

            match resolve_writable_repo(&meta, None, "merge") {
                Err(JigError::AmbiguousRepo { .. }) => {}
                other => panic!("expected AmbiguousRepo, got {:?}", other),
            }
        }

        #[test]
        fn test_resolve_writable_repo_none() {
            let meta = make_meta(
                "test",
                vec![RepoSpec {
                    name: "ro".to_string(),
                    source: "/tmp/ro".to_string(),
                    writable: false,
                }],
            );

            match resolve_writable_repo(&meta, None, "merge") {
                Err(JigError::Command { detail, .. }) => {
                    assert!(detail.contains("No writable repos"));
                }
                other => panic!("expected Command error, got {:?}", other),
            }
        }

        #[test]
        fn test_resolve_writable_repo_explicit() {
            let meta = make_meta(
                "test",
                vec![
                    RepoSpec {
                        name: "a".to_string(),
                        source: "/tmp/a".to_string(),
                        writable: true,
                    },
                    RepoSpec {
                        name: "b".to_string(),
                        source: "/tmp/b".to_string(),
                        writable: true,
                    },
                ],
            );

            let repo = resolve_writable_repo(&meta, Some("b"), "merge").unwrap();
            assert_eq!(repo.name, "b");
        }
    }
}
