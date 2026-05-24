use crate::error::JigError;
use serde::Deserialize;
use std::path::PathBuf;

/// On-disk config file (~/.config/jig/config.toml)
#[derive(Debug, Default, Deserialize)]
pub struct ConfigFile {
    pub root: Option<String>,
    pub mount_dir: Option<String>,
    pub vmm: Option<VmmConfigFile>,
}

/// `[vmm]` table in the config file. Each command is an argv vector with a
/// `{vm}` placeholder. Omitted keys fall back to the built-in default.
#[derive(Debug, Default, Deserialize)]
pub struct VmmConfigFile {
    pub start: Option<Vec<String>>,
    pub stop: Option<Vec<String>>,
    pub status: Option<Vec<String>>,
}

/// Fully resolved configuration. All fields have values.
#[derive(Debug, Clone)]
pub struct Config {
    pub root: PathBuf,
    pub mount_dir: PathBuf,
    pub vmm: VmmConfig,
}

/// Resolved VMM command contract. Each field is a non-empty argv vector in
/// which at least one argument contains the `{vm}` placeholder.
#[derive(Debug, Clone)]
pub struct VmmConfig {
    pub start: Vec<String>,
    pub stop: Vec<String>,
    pub status: Vec<String>,
}

impl Default for VmmConfig {
    /// The default contract targets systemd `microvm@<vm>.service` units,
    /// reproducing jig's historical behavior.
    fn default() -> Self {
        let unit_cmd = |verb: &str| {
            vec![
                "systemctl".to_string(),
                verb.to_string(),
                "microvm@{vm}.service".to_string(),
            ]
        };
        VmmConfig {
            start: unit_cmd("start"),
            stop: unit_cmd("stop"),
            status: unit_cmd("is-active"),
        }
    }
}

impl Config {
    /// Build a VM manager from the resolved VMM command contract.
    pub fn vm_manager(&self) -> crate::exec::CommandVmManager {
        crate::exec::CommandVmManager::new(
            self.vmm.start.clone(),
            self.vmm.stop.clone(),
            self.vmm.status.clone(),
        )
    }
}

/// Environment values needed for config resolution.
/// Extracted for testability (avoids unsafe env::set_var in tests).
pub struct ConfigEnv {
    pub jig_root: Option<String>,
    pub jig_mount_dir: Option<String>,
    pub home: Option<String>,
}

impl ConfigEnv {
    /// Read from the actual process environment.
    pub fn from_process() -> Self {
        ConfigEnv {
            jig_root: std::env::var("JIG_ROOT").ok(),
            jig_mount_dir: std::env::var("JIG_MOUNT_DIR").ok(),
            home: std::env::var("HOME").ok(),
        }
    }
}

/// Resolution order: flag > env > config file > default.
pub fn resolve_config(
    flag_root: Option<&str>,
    flag_mount_dir: Option<&str>,
) -> Result<Config, JigError> {
    resolve_config_with_env(flag_root, flag_mount_dir, &ConfigEnv::from_process())
}

/// Testable config resolution that accepts environment explicitly.
pub fn resolve_config_with_env(
    flag_root: Option<&str>,
    flag_mount_dir: Option<&str>,
    env: &ConfigEnv,
) -> Result<Config, JigError> {
    let config_file = load_config_file()?;

    let root = flag_root
        .map(String::from)
        .or_else(|| env.jig_root.clone())
        .or(config_file.root)
        .unwrap_or_else(|| "~/jigs".to_string());

    let mount_dir = flag_mount_dir
        .map(String::from)
        .or_else(|| env.jig_mount_dir.clone())
        .or(config_file.mount_dir)
        .unwrap_or_else(|| "/var/lib/jig-mounts".to_string());

    // VMM contract: config-file `[vmm]` table over built-in defaults, per key.
    let default_vmm = VmmConfig::default();
    let vmm_file = config_file.vmm.unwrap_or_default();
    let vmm = VmmConfig {
        start: vmm_file.start.unwrap_or(default_vmm.start),
        stop: vmm_file.stop.unwrap_or(default_vmm.stop),
        status: vmm_file.status.unwrap_or(default_vmm.status),
    };
    validate_vmm(&vmm)?;

    Ok(Config {
        root: expand_tilde(&root, env.home.as_deref()),
        mount_dir: PathBuf::from(mount_dir),
        vmm,
    })
}

/// Each VMM command must be a non-empty argv and must reference the `{vm}`
/// placeholder, or the VM name would never reach the command.
fn validate_vmm(vmm: &VmmConfig) -> Result<(), JigError> {
    for (name, args) in [
        ("start", &vmm.start),
        ("stop", &vmm.stop),
        ("status", &vmm.status),
    ] {
        if args.is_empty() {
            return Err(JigError::InvalidVmmConfig {
                detail: format!("vmm.{name} is empty; expected a command (program + args)"),
            });
        }
        if !args.iter().any(|a| a.contains("{vm}")) {
            return Err(JigError::InvalidVmmConfig {
                detail: format!(
                    "vmm.{name} must include the {{vm}} placeholder in at least one argument"
                ),
            });
        }
    }
    Ok(())
}

fn load_config_file() -> Result<ConfigFile, JigError> {
    let config_path = config_file_path();
    if !config_path.exists() {
        return Ok(ConfigFile::default());
    }
    let content = std::fs::read_to_string(&config_path).map_err(|e| JigError::Io {
        context: format!("reading config file {}", config_path.display()),
        source: e,
    })?;
    toml::from_str(&content).map_err(|e| JigError::TomlParse {
        context: format!("parsing config file {}", config_path.display()),
        source: e,
    })
}

fn config_file_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        PathBuf::from(dir).join("jig").join("config.toml")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home)
            .join(".config")
            .join("jig")
            .join("config.toml")
    } else {
        PathBuf::from("/etc/jig/config.toml")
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
            expand_tilde("~/jigs", Some("/home/testuser")),
            PathBuf::from("/home/testuser/jigs")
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
        assert_eq!(expand_tilde("~/jigs", None), PathBuf::from("~/jigs"));
    }

    #[test]
    fn test_resolve_config_flag_overrides() {
        let env = ConfigEnv {
            jig_root: Some("/env/root".to_string()),
            jig_mount_dir: Some("/env/mount".to_string()),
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
            jig_root: Some("/env/root".to_string()),
            jig_mount_dir: Some("/env/mount".to_string()),
            home: Some("/home/testuser".to_string()),
        };
        let config = resolve_config_with_env(None, None, &env).unwrap();
        assert_eq!(config.root, PathBuf::from("/env/root"));
        assert_eq!(config.mount_dir, PathBuf::from("/env/mount"));
    }

    #[test]
    fn test_resolve_config_defaults() {
        let env = ConfigEnv {
            jig_root: None,
            jig_mount_dir: None,
            home: Some("/home/testuser".to_string()),
        };
        let config = resolve_config_with_env(None, None, &env).unwrap();
        assert_eq!(config.root, PathBuf::from("/home/testuser/jigs"));
        assert_eq!(config.mount_dir, PathBuf::from("/var/lib/jig-mounts"));
    }

    #[test]
    fn test_default_vmm_targets_systemd() {
        let vmm = VmmConfig::default();
        assert_eq!(
            vmm.start,
            vec!["systemctl", "start", "microvm@{vm}.service"]
        );
        assert_eq!(vmm.stop, vec!["systemctl", "stop", "microvm@{vm}.service"]);
        assert_eq!(
            vmm.status,
            vec!["systemctl", "is-active", "microvm@{vm}.service"]
        );
    }

    #[test]
    fn test_vmm_config_file_parses() {
        let toml = r#"
            [vmm]
            start  = ["my-vmm", "up", "{vm}"]
            stop   = ["my-vmm", "down", "{vm}"]
            status = ["my-vmm", "state", "{vm}"]
        "#;
        let parsed: ConfigFile = toml::from_str(toml).unwrap();
        let vmm = parsed.vmm.expect("vmm table");
        assert_eq!(vmm.start.unwrap(), vec!["my-vmm", "up", "{vm}"]);
        assert_eq!(vmm.stop.unwrap(), vec!["my-vmm", "down", "{vm}"]);
        assert_eq!(vmm.status.unwrap(), vec!["my-vmm", "state", "{vm}"]);
    }

    #[test]
    fn test_validate_vmm_accepts_default() {
        assert!(validate_vmm(&VmmConfig::default()).is_ok());
    }

    #[test]
    fn test_validate_vmm_rejects_missing_placeholder() {
        let vmm = VmmConfig {
            start: vec!["systemctl".into(), "start".into(), "microvm.service".into()],
            ..VmmConfig::default()
        };
        match validate_vmm(&vmm) {
            Err(JigError::InvalidVmmConfig { detail }) => assert!(detail.contains("{vm}")),
            other => panic!("expected InvalidVmmConfig, got {other:?}"),
        }
    }

    #[test]
    fn test_validate_vmm_rejects_empty() {
        let vmm = VmmConfig {
            stop: vec![],
            ..VmmConfig::default()
        };
        match validate_vmm(&vmm) {
            Err(JigError::InvalidVmmConfig { detail }) => assert!(detail.contains("stop")),
            other => panic!("expected InvalidVmmConfig, got {other:?}"),
        }
    }
}
