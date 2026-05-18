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

/// Resolution order: flag > env > config file > default.
pub fn resolve_config(
    flag_root: Option<&str>,
    flag_mount_dir: Option<&str>,
) -> Result<Config, BenchError> {
    let config_file = load_config_file()?;

    let root = flag_root
        .map(String::from)
        .or_else(|| std::env::var("BENCH_ROOT").ok())
        .or(config_file.root)
        .unwrap_or_else(|| "~/benches".to_string());

    let mount_dir = flag_mount_dir
        .map(String::from)
        .or_else(|| std::env::var("BENCH_MOUNT_DIR").ok())
        .or(config_file.mount_dir)
        .unwrap_or_else(|| "/var/lib/bench-mounts".to_string());

    Ok(Config {
        root: expand_tilde(&root),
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

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    if path == "~" {
        if let Ok(home) = std::env::var("HOME") {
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
        // Set HOME for test
        std::env::set_var("HOME", "/home/testuser");
        assert_eq!(expand_tilde("~/benches"), PathBuf::from("/home/testuser/benches"));
        assert_eq!(expand_tilde("~"), PathBuf::from("/home/testuser"));
        assert_eq!(expand_tilde("/absolute/path"), PathBuf::from("/absolute/path"));
    }

    #[test]
    fn test_resolve_config_flag_overrides() {
        // Flags should override everything
        let config = resolve_config(Some("/flag/root"), Some("/flag/mount")).unwrap();
        assert_eq!(config.root, PathBuf::from("/flag/root"));
        assert_eq!(config.mount_dir, PathBuf::from("/flag/mount"));
    }

    #[test]
    fn test_resolve_config_env_overrides() {
        std::env::set_var("BENCH_ROOT", "/env/root");
        std::env::set_var("BENCH_MOUNT_DIR", "/env/mount");
        let config = resolve_config(None, None).unwrap();
        assert_eq!(config.root, PathBuf::from("/env/root"));
        assert_eq!(config.mount_dir, PathBuf::from("/env/mount"));
        std::env::remove_var("BENCH_ROOT");
        std::env::remove_var("BENCH_MOUNT_DIR");
    }
}
