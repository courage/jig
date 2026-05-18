use crate::cli::OutputFormat;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::BenchError;
use std::collections::HashSet;

struct DoctorOutput {
    issues: Vec<String>,
}

impl CommandOutput for DoctorOutput {
    fn print_human(&self) {
        if self.issues.is_empty() {
            println!("All clear. No issues found.");
        } else {
            println!("Found {} issue(s):\n", self.issues.len());
            for (i, issue) in self.issues.iter().enumerate() {
                println!("  {}. {}", i + 1, issue);
            }
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "issues": self.issues,
            "issue_count": self.issues.len(),
        })
    }
}

pub fn run(config: &Config, format: &OutputFormat) -> Result<(), BenchError> {
    let mut issues = Vec::new();

    // 1. Scan meta/ for all .toml files
    let meta_dir = config.root.join("meta");
    let mut meta_names: HashSet<String> = HashSet::new();
    if meta_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&meta_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                        meta_names.insert(stem.to_string());

                        // Validate meta file parses correctly
                        match std::fs::read_to_string(&path) {
                            Ok(content) => {
                                if let Err(e) = toml::from_str::<crate::types::BenchMeta>(&content)
                                {
                                    issues.push(format!(
                                        "Corrupt metadata: meta/{}.toml — {}",
                                        stem, e
                                    ));
                                }
                            }
                            Err(e) => {
                                issues
                                    .push(format!("Unreadable metadata: meta/{}.toml — {}", stem, e));
                            }
                        }
                    }
                }
            }
        }
    }

    // 2. Scan data/ for all directories
    let data_dir = config.root.join("data");
    let mut data_names: HashSet<String> = HashSet::new();
    if data_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&data_dir) {
            for entry in entries.flatten() {
                if entry.path().is_dir() {
                    if let Some(name) = entry.file_name().to_str() {
                        data_names.insert(name.to_string());
                    }
                }
            }
        }
    }

    // 3. Orphaned data: data dirs with no metadata
    for name in data_names.difference(&meta_names) {
        issues.push(format!(
            "Orphaned data directory: data/{name}/ (no matching metadata)"
        ));
    }

    // 4. Orphaned meta: metadata with no data directory
    for name in meta_names.difference(&data_names) {
        issues.push(format!(
            "Orphaned metadata: meta/{name}.toml (no matching data directory)"
        ));
    }

    // 5. Scan mount_dir symlinks
    if config.mount_dir.exists() {
        if let Ok(entries) = std::fs::read_dir(&config.mount_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_symlink() {
                    let vm_name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("unknown");

                    match std::fs::read_link(&path) {
                        Ok(target) => {
                            if !target.exists() {
                                issues.push(format!(
                                    "Broken symlink: {vm_name} → {} (target missing)",
                                    target.display()
                                ));
                            } else {
                                // Check if target is a known bench data dir
                                let bench_name = target
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("");
                                if !data_names.contains(bench_name) {
                                    issues.push(format!(
                                        "Symlink {vm_name} points to non-bench directory: {}",
                                        target.display()
                                    ));
                                }

                                // Check if VM unit is active
                                match crate::exec::systemctl::is_active(vm_name) {
                                    Ok(false) => {
                                        issues.push(format!(
                                            "VM {vm_name} not running but symlink exists (stale attachment)"
                                        ));
                                    }
                                    Err(_) => {
                                        // Can't check — might be on a system without systemctl
                                    }
                                    Ok(true) => {} // fine
                                }
                            }
                        }
                        Err(e) => {
                            issues.push(format!(
                                "Cannot read symlink {vm_name}: {e}"
                            ));
                        }
                    }
                }
            }
        }
    }

    // 6. Check for stale intent log
    match crate::intent::check_stale_intent(&config.root) {
        Ok(Some(intent)) => {
            issues.push(format!(
                "Stale intent log found (PID {} no longer running): {:?}",
                intent.pid, intent.operation
            ));
        }
        Ok(None) => {}
        Err(e) => {
            issues.push(format!("Cannot read intent log: {e}"));
        }
    }

    let output = DoctorOutput { issues };
    output.print(format);
    Ok(())
}
