use crate::error::BenchError;
use serde::Deserialize;
use std::path::PathBuf;

/// On-disk config file (~/.config/bench/config.toml)
#[derive(Debug, Default, Deserialize)]
pub struct ConfigFile {
    pub root: Option<String>,
    pub mount_dir: Option<String>,
}

/// Fully resolved configuration. All fields have values.
#[derive(Debug, Clone)]
pub struct Config {
    pub root: PathBuf,
    pub mount_dir: PathBuf,
}

/// Environment values needed for config resolution.
/// Extracted for testability (avoids unsafe env::set_var in tests).
pub struct ConfigEnv {
    pub bench_root: Option<String>,
    pub bench_mount_dir: Option<String>,
    pub home: Option<String>,
}

impl ConfigEnv {
    /// Read from the actual process environment.
    pub fn from_process() -> Self {
        ConfigEnv {
            bench_root: std::env::var("BENCH_ROOT").ok(),
            bench_mount_dir: std::env::var("BENCH_MOUNT_DIR").ok(),
            home: std::env::var("HOME").ok(),
        }
    }
}

/// Resolution order: flag > env > config file > default.
pub fn resolve_config(
    flag_root: Option<&str>,
    flag_mount_dir: Option<&str>,
) -> Result<Config, BenchError> {
    resolve_config_with_env(flag_root, flag_mount_dir, &ConfigEnv::from_process())
}

/// Testable config resolution that accepts environment explicitly.
pub fn resolve_config_with_env(
    flag_root: Option<&str>,
    flag_mount_dir: Option<&str>,
    env: &ConfigEnv,
) -> Result<Config, BenchError> {
    let config_file = load_config_file()?;

    let root = flag_root
        .map(String::from)
        .or_else(|| env.bench_root.clone())
        .or(config_file.root)
        .unwrap_or_else(|| "~/benches".to_string());

    let mount_dir = flag_mount_dir
        .map(String::from)
        .or_else(|| env.bench_mount_dir.clone())
        .or(config_file.mount_dir)
        .unwrap_or_else(|| "/var/lib/bench-mounts".to_string());

    Ok(Config {
        root: expand_tilde(&root, env.home.as_deref()),
        mount_dir: PathBuf::from(mount_dir),
    })
}

fn load_config_file() -> Result<ConfigFile, BenchError> {
    let config_path = config_file_path();
    if !config_path.exists() {
        return Ok(ConfigFile::default());
    }
    let content = std::fs::read_to_string(&config_path).map_err(|e| BenchError::Io {
        context: format!("reading config file {}", config_path.display()),
        source: e,
    })?;
    toml::from_str(&content).map_err(|e| BenchError::TomlParse {
        context: format!("parsing config file {}", config_path.display()),
        source: e,
    })
}

fn config_file_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        PathBuf::from(dir).join("bench").join("config.toml")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home)
            .join(".config")
            .join("bench")
            .join("config.toml")
    } else {
        PathBuf::from("/etc/bench/config.toml")
    }
}

fn expand_tilde(path: &str, home: Option<&str>) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home {
            return PathBuf::from(home).join(rest);
        }
    }
    if path == "~" {
        if let Some(home) = home {
            return PathBuf::from(home);
        }
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_expand_tilde() {
        assert_eq!(
            expand_tilde("~/benches", Some("/home/testuser")),
            PathBuf::from("/home/testuser/benches")
        );
        assert_eq!(
            expand_tilde("~", Some("/home/testuser")),
            PathBuf::from("/home/testuser")
        );
        assert_eq!(
            expand_tilde("/absolute/path", Some("/home/testuser")),
            PathBuf::from("/absolute/path")
        );
        // No home available
        assert_eq!(expand_tilde("~/benches", None), PathBuf::from("~/benches"));
    }

    #[test]
    fn test_resolve_config_flag_overrides() {
        let env = ConfigEnv {
            bench_root: Some("/env/root".to_string()),
            bench_mount_dir: Some("/env/mount".to_string()),
            home: Some("/home/testuser".to_string()),
        };
        // Flags should override everything
        let config =
            resolve_config_with_env(Some("/flag/root"), Some("/flag/mount"), &env).unwrap();
        assert_eq!(config.root, PathBuf::from("/flag/root"));
        assert_eq!(config.mount_dir, PathBuf::from("/flag/mount"));
    }

    #[test]
    fn test_resolve_config_env_overrides() {
        let env = ConfigEnv {
            bench_root: Some("/env/root".to_string()),
            bench_mount_dir: Some("/env/mount".to_string()),
            home: Some("/home/testuser".to_string()),
        };
        let config = resolve_config_with_env(None, None, &env).unwrap();
        assert_eq!(config.root, PathBuf::from("/env/root"));
        assert_eq!(config.mount_dir, PathBuf::from("/env/mount"));
    }

    #[test]
    fn test_resolve_config_defaults() {
        let env = ConfigEnv {
            bench_root: None,
            bench_mount_dir: None,
            home: Some("/home/testuser".to_string()),
        };
        let config = resolve_config_with_env(None, None, &env).unwrap();
        assert_eq!(config.root, PathBuf::from("/home/testuser/benches"));
        assert_eq!(config.mount_dir, PathBuf::from("/var/lib/bench-mounts"));
    }
}
