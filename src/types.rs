use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Current schema version. Reject files with schema > CURRENT_SCHEMA.
pub const CURRENT_SCHEMA: u32 = 1;

/// On-disk metadata schema. One file per bench at meta/<name>.toml.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchMeta {
    pub schema: u32,
    pub bench: BenchInfo,
    pub repos: Vec<RepoSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub state: BenchState,
    pub created: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_active: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_merged: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BenchState {
    Active,
    Shelved,
}

impl std::fmt::Display for BenchState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BenchState::Active => write!(f, "active"),
            BenchState::Shelved => write!(f, "shelved"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoSpec {
    pub name: String,
    pub source: String,
    pub writable: bool,
}

/// Parsed from --repo <source>:<mode>[:<name>]
#[derive(Debug, Clone)]
pub struct RepoFlag {
    pub source: String,
    pub writable: bool,
    pub explicit_name: Option<String>,
}

/// All resolved paths for a bench, computed from config.
#[derive(Debug, Clone)]
pub struct BenchPaths {
    #[allow(dead_code)]
    pub root: PathBuf,
    pub meta_file: PathBuf,
    pub data_dir: PathBuf,
    pub repos_writable: PathBuf,
    pub repos_readonly: PathBuf,
    pub artifacts: PathBuf,
    pub workspaces: PathBuf,
    pub ephemeral: PathBuf,
    pub prompt: PathBuf,
}

impl BenchPaths {
    pub fn new(root: &Path, name: &str) -> Self {
        let data_dir = root.join("data").join(name);
        BenchPaths {
            root: root.to_owned(),
            meta_file: root.join("meta").join(format!("{name}.toml")),
            repos_writable: data_dir.join("repos").join("writable"),
            repos_readonly: data_dir.join("repos").join("readonly"),
            artifacts: data_dir.join("artifacts"),
            workspaces: data_dir.join("workspaces"),
            ephemeral: data_dir.join("ephemeral"),
            prompt: data_dir.join("prompt.md"),
            data_dir,
        }
    }

    /// Create the full directory tree for a new bench.
    pub fn create_dirs(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.repos_writable)?;
        std::fs::create_dir_all(&self.repos_readonly)?;
        std::fs::create_dir_all(&self.artifacts)?;
        std::fs::create_dir_all(&self.workspaces)?;
        std::fs::create_dir_all(&self.ephemeral)?;
        Ok(())
    }
}

/// Parse --repo flag value: <source>:<mode>[:<name>]
/// We find mode by scanning from the right: the rightmost segment that is
/// "rw" or "ro" is the mode delimiter. Everything to its left is the source,
/// everything to its right (if any) is the explicit name.
pub fn parse_repo_flag(value: &str) -> Result<RepoFlag, crate::error::BenchError> {
    // Try 3-part split first: <…>:<mode>:<name>
    if let Some((rest, name)) = value.rsplit_once(':') {
        if let Some((source, mode)) = rest.rsplit_once(':') {
            if is_mode(mode) {
                return Ok(RepoFlag {
                    source: source.to_string(),
                    writable: mode == "rw",
                    explicit_name: Some(name.to_string()),
                });
            }
        }
        // 2-part: the last segment could be the mode itself
        if is_mode(name) {
            return Ok(RepoFlag {
                source: rest.to_string(),
                writable: name == "rw",
                explicit_name: None,
            });
        }
    }

    Err(crate::error::BenchError::InvalidRepoSpec(format!(
        "Invalid repo spec: \"{value}\"\n\
         Expected: <source>:<mode> or <source>:<mode>:<name>\n  \
         where mode is 'rw' or 'ro'\n\
         Examples:\n  \
         --repo /path/to/repo:rw\n  \
         --repo https://github.com/org/repo.git:ro\n  \
         --repo /path/to/repo:rw:my-name"
    )))
}

fn is_mode(s: &str) -> bool {
    s == "rw" || s == "ro"
}

/// Derive repo name from source path/URL.
pub fn derive_repo_name(source: &str) -> String {
    let path = source.trim_end_matches('/');
    let basename = path.rsplit('/').next().unwrap_or(path);
    let name = basename.strip_suffix(".git").unwrap_or(basename);

    // "." and ".." are not usable as directory names — resolve via canonicalize
    // so that "." becomes the actual directory name (e.g. "managed-benches").
    if name == "." || name == ".." {
        if let Ok(canonical) = std::path::Path::new(source).canonicalize() {
            if let Some(file_name) = canonical.file_name() {
                return file_name.to_string_lossy().into_owned();
            }
        }
        return "unnamed-repo".to_string();
    }

    if name.is_empty() {
        "unnamed-repo".to_string()
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_repo_flag_local_rw() {
        let flag = parse_repo_flag("/path/to/repo:rw").unwrap();
        assert_eq!(flag.source, "/path/to/repo");
        assert!(flag.writable);
        assert!(flag.explicit_name.is_none());
    }

    #[test]
    fn test_parse_repo_flag_url_ro() {
        let flag = parse_repo_flag("https://github.com/org/repo.git:ro").unwrap();
        assert_eq!(flag.source, "https://github.com/org/repo.git");
        assert!(!flag.writable);
        assert!(flag.explicit_name.is_none());
    }

    #[test]
    fn test_parse_repo_flag_with_explicit_name() {
        let flag = parse_repo_flag("/path/to/repo:rw:my-name").unwrap();
        assert_eq!(flag.source, "/path/to/repo");
        assert!(flag.writable);
        assert_eq!(flag.explicit_name.as_deref(), Some("my-name"));
    }

    #[test]
    fn test_parse_repo_flag_url_with_colons() {
        let flag = parse_repo_flag("https://example.com:8080/repo.git:ro").unwrap();
        assert_eq!(flag.source, "https://example.com:8080/repo.git");
        assert!(!flag.writable);
    }

    #[test]
    fn test_parse_repo_flag_invalid() {
        assert!(parse_repo_flag("just-a-path").is_err());
        assert!(parse_repo_flag("/path:xx").is_err());
    }

    #[test]
    fn test_derive_repo_name_local_path() {
        assert_eq!(derive_repo_name("/home/user/my-project"), "my-project");
    }

    #[test]
    fn test_derive_repo_name_url_with_git() {
        assert_eq!(
            derive_repo_name("https://github.com/org/repo.git"),
            "repo"
        );
    }

    #[test]
    fn test_derive_repo_name_trailing_slash() {
        assert_eq!(derive_repo_name("/path/to/repo/"), "repo");
    }

    #[test]
    fn test_derive_repo_name_dot() {
        // "." should resolve to the current directory's basename, not literally "."
        let name = derive_repo_name(".");
        assert_ne!(name, ".", "bare '.' must not be used as a repo name");
        assert_ne!(name, "unnamed-repo");
        assert!(!name.is_empty());
    }

    #[test]
    fn test_derive_repo_name_dotdot() {
        // ".." should resolve to the parent directory's basename, not literally ".."
        let name = derive_repo_name("..");
        assert_ne!(name, "..", "bare '..' must not be used as a repo name");
        assert_ne!(name, "unnamed-repo");
        assert!(!name.is_empty());
    }

    #[test]
    fn test_derive_repo_name_relative_path() {
        // "../sibling-project" should give "sibling-project"
        assert_eq!(derive_repo_name("../sibling-project"), "sibling-project");
    }

    #[test]
    fn test_derive_repo_name_relative_with_trailing_slash() {
        assert_eq!(derive_repo_name("./subdir/repo/"), "repo");
    }

    #[test]
    fn test_derive_repo_name_dot_slash() {
        // "./some-repo" should give "some-repo"
        assert_eq!(derive_repo_name("./some-repo"), "some-repo");
    }

    #[test]
    fn test_derive_repo_name_trailing_dot_git_suffix() {
        // "." inside a dir named "foo.git" — the .git stripping shouldn't break things
        assert_eq!(derive_repo_name("/path/to/foo.git"), "foo");
    }

    #[test]
    fn test_derive_repo_name_multiple_trailing_slashes() {
        assert_eq!(derive_repo_name("/path/to/repo///"), "repo");
    }

    #[test]
    fn test_derive_repo_name_url_no_git_suffix() {
        assert_eq!(
            derive_repo_name("https://github.com/org/my-project"),
            "my-project"
        );
    }

    #[test]
    fn test_derive_repo_name_ssh_url() {
        assert_eq!(
            derive_repo_name("git@github.com:org/repo.git"),
            "repo"
        );
    }

    #[test]
    fn test_bench_meta_roundtrip() {
        let meta = BenchMeta {
            schema: CURRENT_SCHEMA,
            bench: BenchInfo {
                name: "test-bench".to_string(),
                description: Some("A test bench".to_string()),
                state: BenchState::Active,
                created: Utc::now(),
                last_active: Some(Utc::now()),
                last_merged: None,
            },
            repos: vec![RepoSpec {
                name: "my-repo".to_string(),
                source: "/path/to/repo".to_string(),
                writable: true,
            }],
        };

        let serialized = toml::to_string(&meta).unwrap();
        let deserialized: BenchMeta = toml::from_str(&serialized).unwrap();
        assert_eq!(deserialized.schema, meta.schema);
        assert_eq!(deserialized.bench.name, meta.bench.name);
        assert_eq!(deserialized.bench.state, meta.bench.state);
        assert_eq!(deserialized.repos.len(), 1);
        assert_eq!(deserialized.repos[0].name, "my-repo");
    }

    #[test]
    fn test_bench_paths_construction() {
        let root = Path::new("/tmp/benches");
        let paths = BenchPaths::new(root, "test");
        assert_eq!(paths.data_dir, PathBuf::from("/tmp/benches/data/test"));
        assert_eq!(
            paths.meta_file,
            PathBuf::from("/tmp/benches/meta/test.toml")
        );
        assert_eq!(
            paths.repos_writable,
            PathBuf::from("/tmp/benches/data/test/repos/writable")
        );
        assert_eq!(
            paths.repos_readonly,
            PathBuf::from("/tmp/benches/data/test/repos/readonly")
        );
        assert_eq!(
            paths.ephemeral,
            PathBuf::from("/tmp/benches/data/test/ephemeral")
        );
    }

    use chrono::Utc;
}
