use crate::error::JigError;
use std::path::Path;
use std::process::{Command, Output};
use std::time::Duration;

/// Run a command, capture stdout/stderr, return structured result.
pub fn run(cmd: &str, args: &[&str], cwd: Option<&Path>) -> Result<Output, JigError> {
    tracing::debug!(cmd, ?args, ?cwd, "exec");
    let mut command = Command::new(cmd);
    command.args(args);
    command.stdin(std::process::Stdio::null());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let output = command.output().map_err(|e| JigError::Io {
        context: format!("running {cmd}"),
        source: e,
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(JigError::Command {
            context: format!("{cmd} {}", args.join(" ")),
            detail: stderr.trim().to_string(),
        });
    }
    // Log non-empty stderr on success (e.g. git warnings)
    if !output.stderr.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        tracing::debug!(cmd, stderr = %stderr.trim(), "subprocess stderr on success");
    }
    Ok(output)
}

/// Run a command allowing failure (returns output regardless of exit code).
pub fn run_unchecked(cmd: &str, args: &[&str], cwd: Option<&Path>) -> Result<Output, JigError> {
    tracing::debug!(cmd, ?args, ?cwd, "exec (unchecked)");
    let mut command = Command::new(cmd);
    command.args(args);
    command.stdin(std::process::Stdio::null());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    command.output().map_err(|e| JigError::Io {
        context: format!("running {cmd}"),
        source: e,
    })
}

pub mod git {
    use super::*;

    pub fn clone_bare(url: &str, dest: &Path) -> Result<(), JigError> {
        // Build Command directly to avoid to_string_lossy() corrupting non-UTF-8 paths
        tracing::debug!(url, dest = %dest.display(), "git clone --bare");
        let output = Command::new("git")
            .args(["clone", "--bare", url])
            .arg(dest)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| JigError::Io {
                context: "running git clone --bare".to_string(),
                source: e,
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(JigError::GitFailed {
                context: format!("clone --bare {url}"),
                detail: stderr.trim().to_string(),
            });
        }
        Ok(())
    }

    pub fn clone_from_local(src: &Path, dest: &Path) -> Result<(), JigError> {
        // Build Command directly to avoid to_string_lossy() corrupting non-UTF-8 paths
        tracing::debug!(src = %src.display(), dest = %dest.display(), "git clone");
        let output = Command::new("git")
            .arg("clone")
            .arg(src)
            .arg(dest)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|e| JigError::Io {
                context: "running git clone".to_string(),
                source: e,
            })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(JigError::GitFailed {
                context: format!("clone {}", src.display()),
                detail: stderr.trim().to_string(),
            });
        }
        Ok(())
    }

    pub fn remove_remotes(repo: &Path) -> Result<(), JigError> {
        let output = run("git", &["remote"], Some(repo))?;
        let remotes = String::from_utf8_lossy(&output.stdout);
        for remote in remotes.lines() {
            let remote = remote.trim();
            if !remote.is_empty() {
                run("git", &["remote", "remove", remote], Some(repo))?;
            }
        }
        Ok(())
    }

    pub fn add_remote(repo: &Path, name: &str, url: &str) -> Result<(), JigError> {
        run("git", &["remote", "add", name, url], Some(repo)).map(|_| ())
    }

    pub fn fetch_remote(repo: &Path, remote: &str) -> Result<(), JigError> {
        run("git", &["fetch", remote], Some(repo)).map(|_| ())
    }

    pub fn remove_remote(repo: &Path, name: &str) -> Result<(), JigError> {
        run("git", &["remote", "remove", name], Some(repo)).map(|_| ())
    }

    pub fn rev_parse(repo: &Path, rev: &str) -> Result<String, JigError> {
        let output = run("git", &["rev-parse", rev], Some(repo))?;
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    pub fn log_oneline(repo: &Path, range: &str) -> Result<String, JigError> {
        let output = run(
            "git",
            &["log", "--oneline", range],
            Some(repo),
        )?;
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }

    pub fn is_bare(repo: &Path) -> Result<bool, JigError> {
        let output = run("git", &["rev-parse", "--is-bare-repository"], Some(repo))?;
        Ok(String::from_utf8_lossy(&output.stdout).trim() == "true")
    }

    /// Returns true if `ancestor` is an ancestor of `descendant`.
    pub fn is_ancestor(repo: &Path, ancestor: &str, descendant: &str) -> Result<bool, JigError> {
        let result = run_unchecked(
            "git",
            &["merge-base", "--is-ancestor", ancestor, descendant],
            Some(repo),
        )?;
        Ok(result.status.success())
    }

    pub fn update_ref(repo: &Path, refname: &str, new_oid: &str) -> Result<(), JigError> {
        run("git", &["update-ref", refname, new_oid], Some(repo)).map(|_| ())
    }

    /// List commits reachable from local branches but not from a specific remote's branches.
    /// Empty string means all local work is reachable from the remote (i.e., merged).
    pub fn log_local_only(repo: &Path, exclude_remote: &str) -> Result<String, JigError> {
        let not_remotes = format!("--remotes={}", exclude_remote);
        let result = run_unchecked(
            "git",
            &["log", "--oneline", "--branches", "--not", &not_remotes],
            Some(repo),
        )?;
        Ok(String::from_utf8_lossy(&result.stdout).trim().to_string())
    }
}

pub mod jj {
    use super::*;

    pub fn init_colocate(repo: &Path) -> Result<(), JigError> {
        run("jj", &["git", "init", "--colocate"], Some(repo)).map(|_| ())
    }

    #[allow(dead_code)]
    pub fn workspace_list(repo: &Path) -> Result<Vec<String>, JigError> {
        let output = run("jj", &["workspace", "list"], Some(repo))?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        Ok(stdout
            .lines()
            .filter_map(|line| {
                let name = line.split_whitespace().next()?;
                if name.is_empty() {
                    None
                } else {
                    Some(name.to_string())
                }
            })
            .collect())
    }

    /// Import git refs into jj. Returns Ok(true) if import ran,
    /// Ok(false) if the repo is not a jj repo, or Err on failure.
    pub fn git_import(repo: &Path) -> Result<bool, JigError> {
        if !repo.join(".jj").exists() {
            return Ok(false);
        }
        tracing::debug!(repo = %repo.display(), "importing git refs into jj");
        match run("jj", &["git", "import"], Some(repo)) {
            Ok(_) => Ok(true),
            Err(e) => {
                tracing::warn!(error = %e, "jj git import failed — jj bookmarks may be stale");
                Ok(false)
            }
        }
    }

    /// Export jj bookmarks to git refs. Returns Ok(true) if export ran,
    /// Ok(false) if the repo is not a jj repo, or Err on failure.
    pub fn git_export(repo: &Path) -> Result<bool, JigError> {
        if !repo.join(".jj").exists() {
            return Ok(false);
        }
        tracing::debug!(repo = %repo.display(), "exporting jj bookmarks to git");
        match run("jj", &["git", "export"], Some(repo)) {
            Ok(_) => Ok(true),
            Err(e) => {
                tracing::warn!(error = %e, "jj git export failed — git refs may be stale");
                Ok(false)
            }
        }
    }

    #[allow(dead_code)]
    pub fn log(repo: &Path, extra_args: &[&str]) -> Result<String, JigError> {
        let mut args = vec!["log"];
        args.extend_from_slice(extra_args);
        let output = run("jj", &args, Some(repo))?;
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}

/// Tri-state VM unit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmState {
    Active,
    Inactive,
    Failed,
}

pub mod systemctl {
    use super::*;

    const TIMEOUT_SECS: u64 = 30;

    pub fn stop_vm(vm_name: &str) -> Result<(), JigError> {
        let unit = format!("microvm@{vm_name}.service");
        // Use --no-block=false (default) so systemctl blocks until stopped
        run_with_timeout("systemctl", &["stop", &unit], TIMEOUT_SECS)?;
        verify_inactive(vm_name)
    }

    pub fn start_vm(vm_name: &str) -> Result<(), JigError> {
        let unit = format!("microvm@{vm_name}.service");
        run_with_timeout("systemctl", &["start", &unit], TIMEOUT_SECS)?;
        verify_active(vm_name)
    }

    pub fn is_active(vm_name: &str) -> Result<bool, JigError> {
        Ok(vm_state(vm_name)? == VmState::Active)
    }

    /// Query the tri-state status of a VM unit.
    pub fn vm_state(vm_name: &str) -> Result<VmState, JigError> {
        let unit = format!("microvm@{vm_name}.service");
        let output = run_unchecked("systemctl", &["is-active", &unit], None)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        match stdout.trim() {
            "active" => Ok(VmState::Active),
            "failed" => Ok(VmState::Failed),
            _ => Ok(VmState::Inactive),
        }
    }

    fn verify_active(vm_name: &str) -> Result<(), JigError> {
        for _ in 0..5 {
            if is_active(vm_name)? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Err(JigError::VmStartFailed {
            vm: vm_name.to_string(),
            reason: "unit did not reach active state after start".to_string(),
        })
    }

    fn verify_inactive(vm_name: &str) -> Result<(), JigError> {
        for _ in 0..5 {
            if !is_active(vm_name)? {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        tracing::warn!(vm = vm_name, "unit still active after stop, proceeding anyway");
        Ok(())
    }

    fn run_with_timeout(cmd: &str, args: &[&str], timeout_secs: u64) -> Result<(), JigError> {
        tracing::debug!(cmd, ?args, timeout_secs, "exec with timeout");
        let mut child = Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| JigError::Io {
                context: format!("running {cmd}"),
                source: e,
            })?;

        let timeout = Duration::from_secs(timeout_secs);
        let start = std::time::Instant::now();
        loop {
            match child.try_wait().map_err(|e| JigError::Io {
                context: format!("waiting for {cmd}"),
                source: e,
            })? {
                Some(status) => {
                    if status.success() {
                        return Ok(());
                    }
                    // Read stderr for the error message
                    let mut stderr_buf = Vec::new();
                    if let Some(mut stderr) = child.stderr.take() {
                        use std::io::Read;
                        let _ = stderr.read_to_end(&mut stderr_buf);
                    }
                    let stderr = String::from_utf8_lossy(&stderr_buf);
                    return Err(JigError::SystemctlFailed {
                        context: format!("{cmd} {}", args.join(" ")),
                        detail: stderr.trim().to_string(),
                    });
                }
                None => {
                    if start.elapsed() > timeout {
                        let _ = child.kill();
                        // Reap the zombie process
                        let _ = child.wait();
                        return Err(JigError::Timeout {
                            context: format!("{cmd} {}", args.join(" ")),
                            timeout_secs,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
        }
    }
}

/// Trait for VM management, enabling test doubles.
pub trait VmManager {
    fn stop(&self, vm: &str) -> Result<(), JigError>;
    fn start(&self, vm: &str) -> Result<(), JigError>;
    #[allow(dead_code)]
    fn is_active(&self, vm: &str) -> Result<bool, JigError>;
}

/// Real implementation using systemd.
pub struct SystemdVmManager;

impl VmManager for SystemdVmManager {
    fn stop(&self, vm: &str) -> Result<(), JigError> {
        systemctl::stop_vm(vm)
    }
    fn start(&self, vm: &str) -> Result<(), JigError> {
        systemctl::start_vm(vm)
    }
    fn is_active(&self, vm: &str) -> Result<bool, JigError> {
        systemctl::is_active(vm)
    }
}

#[cfg(test)]
pub mod test_support {
    use super::*;
    use std::cell::RefCell;

    /// Test VM manager that records calls and returns configurable responses.
    #[allow(dead_code)]
    pub struct TestVmManager {
        pub calls: RefCell<Vec<(String, String)>>,
        pub active_vms: RefCell<std::collections::HashSet<String>>,
        pub fail_start: RefCell<Option<String>>,
    }

    impl TestVmManager {
        #[allow(dead_code)]
        pub fn new() -> Self {
            TestVmManager {
                calls: RefCell::new(Vec::new()),
                active_vms: RefCell::new(std::collections::HashSet::new()),
                fail_start: RefCell::new(None),
            }
        }
    }

    impl VmManager for TestVmManager {
        fn stop(&self, vm: &str) -> Result<(), JigError> {
            self.calls
                .borrow_mut()
                .push(("stop".to_string(), vm.to_string()));
            self.active_vms.borrow_mut().remove(vm);
            Ok(())
        }

        fn start(&self, vm: &str) -> Result<(), JigError> {
            self.calls
                .borrow_mut()
                .push(("start".to_string(), vm.to_string()));
            if let Some(ref fail_vm) = *self.fail_start.borrow() {
                if fail_vm == vm {
                    return Err(JigError::VmStartFailed {
                        vm: vm.to_string(),
                        reason: "test failure".to_string(),
                    });
                }
            }
            self.active_vms.borrow_mut().insert(vm.to_string());
            Ok(())
        }

        fn is_active(&self, vm: &str) -> Result<bool, JigError> {
            self.calls
                .borrow_mut()
                .push(("is_active".to_string(), vm.to_string()));
            Ok(self.active_vms.borrow().contains(vm))
        }
    }
}
