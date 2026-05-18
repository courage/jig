pub mod attach;
pub mod completions;
pub mod create;
pub mod destroy;
pub mod detach;
pub mod doctor;
pub mod fork;
pub mod list;
pub mod merge;
pub mod shelve;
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
    use crate::error::BenchError;
    use crate::types::{BenchMeta, BenchPaths, CURRENT_SCHEMA};
    use std::collections::HashMap;
    use std::path::Path;

    /// Read and validate a bench's metadata.
    pub fn read_meta(root: &Path, name: &str) -> Result<BenchMeta, BenchError> {
        let paths = BenchPaths::new(root, name);
        if !paths.meta_file.exists() {
            let available = list_bench_names(root)?;
            return Err(BenchError::BenchNotFound {
                name: name.to_string(),
                available: if available.is_empty() {
                    "(none)".to_string()
                } else {
                    available.join(", ")
                },
            });
        }
        let content =
            std::fs::read_to_string(&paths.meta_file).map_err(|e| BenchError::Io {
                context: format!("reading metadata for bench \"{}\"", name),
                source: e,
            })?;
        let meta: BenchMeta = toml::from_str(&content).map_err(|e| BenchError::TomlParse {
            context: format!("parsing metadata for bench \"{}\"", name),
            source: e,
        })?;
        if meta.schema > CURRENT_SCHEMA {
            return Err(BenchError::UnsupportedSchema {
                name: name.to_string(),
                found: meta.schema,
                supported: CURRENT_SCHEMA,
            });
        }
        Ok(meta)
    }

    /// Write metadata to disk.
    pub fn write_meta(root: &Path, name: &str, meta: &BenchMeta) -> Result<(), BenchError> {
        let paths = BenchPaths::new(root, name);
        let meta_dir = paths.meta_file.parent().unwrap();
        std::fs::create_dir_all(meta_dir).map_err(|e| BenchError::Io {
            context: format!("creating meta directory {}", meta_dir.display()),
            source: e,
        })?;
        let content = toml::to_string(meta).map_err(|e| BenchError::TomlSerialize {
            context: format!("serializing metadata for bench \"{}\"", name),
            source: e,
        })?;
        crate::fs::atomic_write_file(&paths.meta_file, content.as_bytes())?;
        Ok(())
    }

    /// List all bench names by scanning meta/ directory.
    pub fn list_bench_names(root: &Path) -> Result<Vec<String>, BenchError> {
        let meta_dir = root.join("meta");
        if !meta_dir.exists() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        let entries = std::fs::read_dir(&meta_dir).map_err(|e| BenchError::Io {
            context: format!("reading meta directory {}", meta_dir.display()),
            source: e,
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| BenchError::Io {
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

    /// Scan mount_dir symlinks to build a bench→vm mapping.
    pub fn scan_vm_attachments(config: &Config) -> Result<HashMap<String, String>, BenchError> {
        let mut map = HashMap::new(); // bench data dir basename → vm name
        if !config.mount_dir.exists() {
            return Ok(map);
        }
        let entries = std::fs::read_dir(&config.mount_dir).map_err(|e| BenchError::Io {
            context: format!("reading mount directory {}", config.mount_dir.display()),
            source: e,
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| BenchError::Io {
                context: "reading mount directory entry".to_string(),
                source: e,
            })?;
            let path = entry.path();
            if path.is_symlink() {
                if let Ok(target) = std::fs::read_link(&path) {
                    // target should be something like <root>/data/<bench-name>
                    if let Some(bench_name) = target.file_name().and_then(|n| n.to_str()) {
                        if let Some(vm_name) = path.file_name().and_then(|n| n.to_str()) {
                            map.insert(bench_name.to_string(), vm_name.to_string());
                        }
                    }
                }
            }
        }
        Ok(map)
    }

    /// Find which VM is attached to a given bench.
    pub fn find_vm_for_bench(
        config: &Config,
        bench_name: &str,
    ) -> Result<Option<String>, BenchError> {
        let attachments = scan_vm_attachments(config)?;
        Ok(attachments.get(bench_name).cloned())
    }

    /// Find which bench a given VM is attached to.
    pub fn find_bench_for_vm(
        config: &Config,
        vm_name: &str,
    ) -> Result<Option<String>, BenchError> {
        if !config.mount_dir.exists() {
            return Ok(None);
        }
        let link = config.mount_dir.join(vm_name);
        if !link.is_symlink() {
            return Ok(None);
        }
        let target = std::fs::read_link(&link).map_err(|e| BenchError::Io {
            context: format!("reading symlink {}", link.display()),
            source: e,
        })?;
        Ok(target.file_name().and_then(|n| n.to_str()).map(String::from))
    }

    /// Resolve which writable repo to use for merge/sync.
    /// If --repo is given, use that. Otherwise auto-select if there's exactly one writable repo.
    pub fn resolve_writable_repo(
        meta: &BenchMeta,
        repo_flag: Option<&str>,
        command: &str,
    ) -> Result<crate::types::RepoSpec, BenchError> {
        let writable_repos: Vec<_> = meta.repos.iter().filter(|r| r.writable).collect();

        if let Some(name) = repo_flag {
            if let Some(repo) = writable_repos.iter().find(|r| r.name == name) {
                return Ok((*repo).clone());
            }
            let available: Vec<_> = writable_repos.iter().map(|r| r.name.as_str()).collect();
            return Err(BenchError::BenchNotFound {
                name: name.to_string(),
                available: available.join(", "),
            });
        }

        match writable_repos.len() {
            0 => Err(BenchError::Command {
                context: format!("bench {command} {}", meta.bench.name),
                detail: "No writable repos in this bench".to_string(),
            }),
            1 => Ok(writable_repos[0].clone()),
            _ => {
                let names: Vec<_> = writable_repos.iter().map(|r| r.name.as_str()).collect();
                Err(BenchError::AmbiguousRepo {
                    bench: meta.bench.name.clone(),
                    repos: names.join(", "),
                    command: command.to_string(),
                })
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::types::{BenchInfo, BenchMeta, BenchState, RepoSpec, CURRENT_SCHEMA};
        use chrono::Utc;
        use tempfile::TempDir;

        fn make_meta(name: &str, repos: Vec<RepoSpec>) -> BenchMeta {
            BenchMeta {
                schema: CURRENT_SCHEMA,
                bench: BenchInfo {
                    name: name.to_string(),
                    description: None,
                    state: BenchState::Active,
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

            assert_eq!(loaded.bench.name, "roundtrip");
            assert_eq!(loaded.bench.state, BenchState::Active);
            assert_eq!(loaded.repos.len(), 1);
            assert_eq!(loaded.repos[0].name, "my-repo");
            assert!(loaded.repos[0].writable);
        }

        #[test]
        fn test_read_meta_not_found() {
            let dir = TempDir::new().unwrap();
            let result = read_meta(dir.path(), "nonexistent");
            match result {
                Err(BenchError::BenchNotFound { name, .. }) => {
                    assert_eq!(name, "nonexistent");
                }
                other => panic!("expected BenchNotFound, got {:?}", other),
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
                Err(BenchError::UnsupportedSchema {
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
        fn test_list_bench_names_empty() {
            let dir = TempDir::new().unwrap();
            let names = list_bench_names(dir.path()).unwrap();
            assert!(names.is_empty());
        }

        #[test]
        fn test_list_bench_names_sorted() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();

            for name in &["charlie", "alpha", "bravo"] {
                let meta = make_meta(name, vec![]);
                write_meta(root, name, &meta).unwrap();
            }

            let names = list_bench_names(root).unwrap();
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
            };

            // Create a symlink: mount/vm-1 -> data/bench-a
            let data_dir = root.join("data/bench-a");
            std::fs::create_dir_all(&data_dir).unwrap();
            std::os::unix::fs::symlink(&data_dir, mount.join("vm-1")).unwrap();

            let map = scan_vm_attachments(&config).unwrap();
            assert_eq!(map.get("bench-a"), Some(&"vm-1".to_string()));
        }

        #[test]
        fn test_find_vm_for_bench() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            let mount = dir.path().join("mount");
            std::fs::create_dir_all(&mount).unwrap();

            let config = Config {
                root: root.to_owned(),
                mount_dir: mount.clone(),
            };

            // No attachments
            assert_eq!(find_vm_for_bench(&config, "bench-a").unwrap(), None);

            // Add attachment
            let data_dir = root.join("data/bench-a");
            std::fs::create_dir_all(&data_dir).unwrap();
            std::os::unix::fs::symlink(&data_dir, mount.join("vm-1")).unwrap();

            assert_eq!(
                find_vm_for_bench(&config, "bench-a").unwrap(),
                Some("vm-1".to_string())
            );
        }

        #[test]
        fn test_find_bench_for_vm() {
            let dir = TempDir::new().unwrap();
            let root = dir.path();
            let mount = dir.path().join("mount");
            std::fs::create_dir_all(&mount).unwrap();

            let config = Config {
                root: root.to_owned(),
                mount_dir: mount.clone(),
            };

            // No attachment
            assert_eq!(find_bench_for_vm(&config, "vm-1").unwrap(), None);

            // Add attachment
            let data_dir = root.join("data/bench-a");
            std::fs::create_dir_all(&data_dir).unwrap();
            std::os::unix::fs::symlink(&data_dir, mount.join("vm-1")).unwrap();

            assert_eq!(
                find_bench_for_vm(&config, "vm-1").unwrap(),
                Some("bench-a".to_string())
            );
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

            let repo = resolve_writable_repo(&meta, None, "sync").unwrap();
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

            match resolve_writable_repo(&meta, None, "sync") {
                Err(BenchError::AmbiguousRepo { .. }) => {}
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

            match resolve_writable_repo(&meta, None, "sync") {
                Err(BenchError::Command { detail, .. }) => {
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

            let repo = resolve_writable_repo(&meta, Some("b"), "sync").unwrap();
            assert_eq!(repo.name, "b");
        }
    }
}
