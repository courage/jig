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

    /// Force the working tree and HEAD onto `refname`, discarding any local
    /// changes. Used to refresh a read-only repo's checkout after its branch
    /// ref has been advanced to the source: read-only copies carry no intended
    /// local edits, and (unlike writable repos) have no jj to reconcile the
    /// working copy, so a plain `update-ref` would leave the checkout stale.
    pub fn checkout_force(repo: &Path, refname: &str) -> Result<(), JigError> {
        run("git", &["checkout", "--force", refname], Some(repo)).map(|_| ())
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

    /// Name (or path) of the `jj` binary to invoke.
    ///
    /// Resolved once per call through the `JIG_JJ_BIN` environment variable,
    /// defaulting to `"jj"` (found on `PATH`). This is the single seam through
    /// which **every** jj invocation in the codebase passes — both the
    /// commands here and the `--verbose` progress queries in
    /// `commands::progress`. It exists so that:
    ///
    /// - jj's absence can be simulated deterministically in tests (point it at
    ///   a nonexistent path, e.g. `JIG_JJ_BIN=/nonexistent/jj`, forcing a real
    ///   spawn `NotFound`); PATH filtering is unreliable because jj and git
    ///   often share a profile bin dir.
    /// - operators can point jig at a specific jj build if `jj` is not on
    ///   `PATH`.
    ///
    /// jj is optional: when the configured binary does not exist, every site
    /// treats the spawn failure the same graceful way as "repo is not
    /// colocated" — the jj step is skipped and a plain-git workflow proceeds.
    /// This is an internal/testing override and is not part of the stable CLI.
    pub fn jj_bin() -> String {
        std::env::var("JIG_JJ_BIN").unwrap_or_else(|_| "jj".into())
    }

    /// True if `err` is a spawn failure because the jj binary could not be
    /// found (jj not installed / `JIG_JJ_BIN` points at a nonexistent path).
    /// Such errors are degraded to "jj unavailable" rather than surfaced.
    pub fn is_unavailable(err: &JigError) -> bool {
        matches!(
            err,
            JigError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound
        )
    }

    pub fn init_colocate(repo: &Path) -> Result<(), JigError> {
        run(&jj_bin(), &["git", "init", "--colocate"], Some(repo)).map(|_| ())
    }

    /// Import git refs into jj. Returns Ok(true) if import ran, Ok(false) if
    /// the repo is not a jj repo or jj is unavailable, or Err on failure.
    pub fn git_import(repo: &Path) -> Result<bool, JigError> {
        if !repo.join(".jj").exists() {
            return Ok(false);
        }
        tracing::debug!(repo = %repo.display(), "importing git refs into jj");
        match run(&jj_bin(), &["git", "import"], Some(repo)) {
            Ok(_) => Ok(true),
            Err(e) if is_unavailable(&e) => {
                // jj not installed: a colocated repo on a host without jj.
                // Treat like "not colocated" — skip, don't fail.
                tracing::info!(repo = %repo.display(), "jj not available; skipping git import");
                Ok(false)
            }
            Err(e) => {
                tracing::warn!(error = %e, "jj git import failed — jj bookmarks may be stale");
                Ok(false)
            }
        }
    }

    /// List committed jj work in `repo` that is NOT reachable from the
    /// bookmarks of the git remote `remote` — i.e. unmerged relative to the
    /// source — *including commits that carry no bookmark*.
    ///
    /// This is the jj-native counterpart to [`git::log_local_only`]. The git
    /// check only sees commits reachable from git refs, which after
    /// `jj git export` are exactly the jj *bookmarks*; committed-but-unbookmarked
    /// jj work has no git ref and is therefore invisible to it. Querying jj
    /// directly closes that gap, so `destroy` cannot silently discard committed
    /// work just because the agent never advanced a bookmark.
    ///
    /// Revset: commits reachable from any visible head that are not in the
    /// ancestry of any `remote` bookmark and are not *blank*
    /// (`::visible_heads() ~ ::remote_bookmarks(remote=exact:"<remote>") ~ (empty() & description(exact:""))`).
    /// Returns one short line per commit (change-id prefix + first description
    /// line); empty means nothing unmerged.
    ///
    /// We drop only *blank* commits — empty tree **and** no description — which
    /// is exactly the trivial fresh working copy jj stacks on top. A bare
    /// `~ empty()` was too broad: it also dropped a *described* working-copy
    /// commit. That bites in multi-workspace jigs, because destroy runs jj from
    /// the primary workspace and jj only snapshots the workspace it is invoked
    /// from — another workspace's on-disk edits are not snapshotted, so its `@`
    /// reads as `empty()` from here even when it holds real work. Its
    /// *description*, however, is recorded in the repo the moment `jj describe`
    /// runs, so keeping any described commit recovers that work (and catches the
    /// description-only case too). Residual gap: edits with no description in a
    /// non-primary, un-snapshotted workspace remain invisible to any jj query
    /// from elsewhere; closing that would require snapshotting each workspace,
    /// whose on-disk path jj does not expose.
    ///
    /// Deliberately **config-independent**: it uses `::visible_heads()`, not
    /// `mutable()`. `mutable()` is `~immutable()`, driven by the host's
    /// `immutable_heads()` config — and destroy runs jj against the host config.
    /// An overly-broad `immutable_heads()` would shrink `mutable()` and make
    /// this *irreversible* gate under-report, silently dropping real work. The
    /// git fallback ([`git::log_local_only`]) is config-independent too; this
    /// matches that safety property.
    ///
    /// The caller must have already fetched `remote` into `repo` (e.g. via
    /// `with_temp_jj_remote`) so the source's bookmarks are visible to jj.
    /// Errors are propagated (not degraded): a failed query must not be read as
    /// "clean".
    pub fn log_unmerged(repo: &Path, remote: &str) -> Result<String, JigError> {
        let revset = format!(
            "::visible_heads() ~ ::remote_bookmarks(remote=exact:{remote:?}) \
             ~ (empty() & description(exact:\"\"))"
        );
        log_revset(repo, &revset)
    }

    /// List committed jj work in `repo` that is on no local bookmark —
    /// "anonymous" commits `jig merge` cannot move (merge only fast-forwards a
    /// bookmark, and only bookmarked work has a git ref to merge). Returns one
    /// short line per commit; empty when all committed work is bookmarked.
    ///
    /// `~ working_copies()` excludes every workspace's `@`, so the ordinary
    /// mid-edit state (a non-empty, unbookmarked working copy) does not trip the
    /// warning on every merge — only committed work left off all bookmarks does.
    /// (Destroy must NOT make this exclusion: a dirty `@` is real work to guard.)
    ///
    /// We drop only *blank* commits — empty tree **and** no description — rather
    /// than every `empty()` commit, matching [`log_unmerged`]: a deliberately
    /// empty but described commit (e.g. a milestone marker) is unbookmarked work
    /// merge cannot move, so it is worth surfacing. `~ working_copies()` already
    /// keeps the multi-workspace `@` blind spot out of scope here.
    ///
    /// Errors are propagated; merge degrades a failure to "no warning" since the
    /// warning is advisory, not a safety gate.
    pub fn log_anonymous(repo: &Path) -> Result<String, JigError> {
        log_revset(
            repo,
            "mutable() ~ ::bookmarks() ~ (empty() & description(exact:\"\")) ~ working_copies()",
        )
    }

    /// Names of jj workspaces in `repo` *other than* the current one — i.e.
    /// every workspace a jj command run here would NOT snapshot.
    ///
    /// jj only snapshots the workspace it is invoked from, and the repo stores
    /// no workspace filesystem paths (the pointer runs the other way: each
    /// workspace's `.jj/repo` references the shared store), so `jj workspace
    /// root` yields only the current workspace's path. A destroy running from
    /// the primary workspace therefore cannot reach into any other workspace to
    /// snapshot it, and cannot see un-snapshotted on-disk edits there — its
    /// recorded `@` may read as blank while real work sits in the working tree.
    /// Destroy treats such workspaces as *unverifiable* and refuses without
    /// `--force`. (A non-primary workspace whose work *is* recorded — described
    /// or snapshotted — is already caught by [`log_unmerged`]; this is the
    /// backstop for the un-snapshotted, undescribed case.)
    ///
    /// The template emits the workspace name (one per line) for every workspace
    /// except the current one (`target.current_working_copy()`). Returns an
    /// empty vec for a single-workspace repo, so ordinary jigs are unaffected.
    pub fn other_workspaces(repo: &Path) -> Result<Vec<String>, JigError> {
        let out = run(
            &jj_bin(),
            &[
                "workspace",
                "list",
                "-T",
                "if(target.current_working_copy(), \"\", name ++ \"\\n\")",
            ],
            Some(repo),
        )?;
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Run `jj log` over `revset`, rendering one commit per line as
    /// `<short-change-id> <first-description-line>`, and return the trimmed
    /// output. Shared by the committed-work queries above.
    fn log_revset(repo: &Path, revset: &str) -> Result<String, JigError> {
        // `change_id.shortest(8)` gives a stable, copy-pasteable prefix; the
        // first description line keeps each entry to one line.
        let template =
            "change_id.shortest(8) ++ \" \" ++ description.first_line() ++ \"\\n\"";
        let out = run(
            &jj_bin(),
            &["log", "--no-graph", "-r", revset, "-T", template],
            Some(repo),
        )?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// Export jj bookmarks to git refs. Returns Ok(true) if export ran,
    /// Ok(false) if the repo is not a jj repo or jj is unavailable, or Err on
    /// failure.
    pub fn git_export(repo: &Path) -> Result<bool, JigError> {
        if !repo.join(".jj").exists() {
            return Ok(false);
        }
        tracing::debug!(repo = %repo.display(), "exporting jj bookmarks to git");
        match run(&jj_bin(), &["git", "export"], Some(repo)) {
            Ok(_) => Ok(true),
            Err(e) if is_unavailable(&e) => {
                tracing::info!(repo = %repo.display(), "jj not available; skipping git export");
                Ok(false)
            }
            Err(e) => {
                tracing::warn!(error = %e, "jj git export failed — git refs may be stale");
                Ok(false)
            }
        }
    }

    /// Add a Git remote through jj (`jj git remote add`). Unlike a bare
    /// `git remote add`, the remote and any bookmarks a later fetch creates are
    /// tracked by jj, so [`git_remote_remove`] can forget them cleanly. Errors
    /// are propagated (the caller has already established jj is available).
    pub fn git_remote_add(repo: &Path, name: &str, url: &str) -> Result<(), JigError> {
        run(&jj_bin(), &["git", "remote", "add", name, url], Some(repo)).map(|_| ())
    }

    /// Fetch a single jj-managed remote (`jj git fetch --remote <name>`),
    /// creating its remote-tracking bookmarks (`<bookmark>@<name>`) in jj.
    pub fn git_fetch_remote(repo: &Path, remote: &str) -> Result<(), JigError> {
        run(&jj_bin(), &["git", "fetch", "--remote", remote], Some(repo)).map(|_| ())
    }

    /// Remove a jj-managed Git remote (`jj git remote remove`). This removes the
    /// underlying git remote *and forgets its remote-tracking bookmarks*, so a
    /// temporary fetch leaves no `<bookmark>@<remote>` residue in jj's view —
    /// the reason the destroy check manages its remote through jj rather than
    /// fetching with git and importing.
    pub fn git_remote_remove(repo: &Path, name: &str) -> Result<(), JigError> {
        run(&jj_bin(), &["git", "remote", "remove", name], Some(repo)).map(|_| ())
    }
}

/// Tri-state VM unit status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmState {
    Active,
    Inactive,
    Failed,
}

/// Execution timeout for the start/stop VM commands.
const VM_COMMAND_TIMEOUT_SECS: u64 = 30;

/// Run an argv vector, ignoring exit status (used for the status command).
fn run_argv_unchecked(argv: &[String]) -> Result<Output, JigError> {
    let (cmd, args) = argv.split_first().ok_or_else(|| JigError::InvalidVmmConfig {
        detail: "empty VM command".to_string(),
    })?;
    tracing::debug!(?argv, "exec vm command (unchecked)");
    Command::new(cmd)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| JigError::Io {
            context: format!("running {cmd}"),
            source: e,
        })
}

/// Run an argv vector with a timeout, failing on non-zero exit.
fn run_argv_with_timeout(argv: &[String], timeout_secs: u64) -> Result<(), JigError> {
    let (cmd, args) = argv.split_first().ok_or_else(|| JigError::InvalidVmmConfig {
        detail: "empty VM command".to_string(),
    })?;
    tracing::debug!(?argv, timeout_secs, "exec vm command with timeout");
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
                return Err(JigError::VmCommandFailed {
                    context: argv.join(" "),
                    detail: stderr.trim().to_string(),
                });
            }
            None => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    // Reap the zombie process
                    let _ = child.wait();
                    return Err(JigError::Timeout {
                        context: argv.join(" "),
                        timeout_secs,
                    });
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
}

/// Trait for VM management, enabling test doubles.
pub trait VmManager {
    fn start(&self, vm: &str) -> Result<(), JigError>;
    fn stop(&self, vm: &str) -> Result<(), JigError>;
    /// Tri-state run status of the VM.
    fn state(&self, vm: &str) -> Result<VmState, JigError>;
}

/// VM manager that drives a configurable triple of external commands.
///
/// Each command is an argv vector in which the `{vm}` token is replaced with
/// the VM name. Commands are executed directly (no shell). See `DESIGN.md`
/// "VMM command contract" for the full semantics.
pub struct CommandVmManager {
    start: Vec<String>,
    stop: Vec<String>,
    status: Vec<String>,
}

impl CommandVmManager {
    pub fn new(start: Vec<String>, stop: Vec<String>, status: Vec<String>) -> Self {
        CommandVmManager { start, stop, status }
    }

    /// Poll `state` until the VM is active, or fail after a fixed number of tries.
    fn verify_active(&self, vm: &str) -> Result<(), JigError> {
        for _ in 0..5 {
            if self.state(vm)? == VmState::Active {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        Err(JigError::VmStartFailed {
            vm: vm.to_string(),
            reason: "VM did not reach active state after start".to_string(),
        })
    }

    /// Poll `state` until the VM is no longer active; warn and proceed otherwise.
    fn verify_inactive(&self, vm: &str) -> Result<(), JigError> {
        for _ in 0..5 {
            if self.state(vm)? != VmState::Active {
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        tracing::warn!(vm, "VM still active after stop, proceeding anyway");
        Ok(())
    }
}

/// Replace the `{vm}` token in each argument of a command template.
pub fn substitute(template: &[String], vm: &str) -> Vec<String> {
    template.iter().map(|arg| arg.replace("{vm}", vm)).collect()
}

impl VmManager for CommandVmManager {
    fn start(&self, vm: &str) -> Result<(), JigError> {
        run_argv_with_timeout(&substitute(&self.start, vm), VM_COMMAND_TIMEOUT_SECS)?;
        self.verify_active(vm)
    }

    fn stop(&self, vm: &str) -> Result<(), JigError> {
        run_argv_with_timeout(&substitute(&self.stop, vm), VM_COMMAND_TIMEOUT_SECS)?;
        self.verify_inactive(vm)
    }

    fn state(&self, vm: &str) -> Result<VmState, JigError> {
        let argv = substitute(&self.status, vm);
        let output = run_argv_unchecked(&argv)?;
        let stdout = String::from_utf8_lossy(&output.stdout);
        // Exit code is ignored; the run state is read from stdout.
        Ok(match stdout.lines().next().unwrap_or("").trim() {
            "active" => VmState::Active,
            "failed" => VmState::Failed,
            _ => VmState::Inactive,
        })
    }
}

#[cfg(test)]
pub mod test_support {
    use super::*;
    use std::cell::RefCell;

    /// Test VM manager that records calls and returns configurable responses.
    pub struct TestVmManager {
        pub calls: RefCell<Vec<(String, String)>>,
        pub active_vms: RefCell<std::collections::HashSet<String>>,
        /// VMs reported as failed by `state` (takes precedence over active).
        pub failed_vms: RefCell<std::collections::HashSet<String>>,
        pub fail_start: RefCell<Option<String>>,
    }

    impl Default for TestVmManager {
        fn default() -> Self {
            Self::new()
        }
    }

    impl TestVmManager {
        pub fn new() -> Self {
            TestVmManager {
                calls: RefCell::new(Vec::new()),
                active_vms: RefCell::new(std::collections::HashSet::new()),
                failed_vms: RefCell::new(std::collections::HashSet::new()),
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

        fn state(&self, vm: &str) -> Result<VmState, JigError> {
            self.calls
                .borrow_mut()
                .push(("state".to_string(), vm.to_string()));
            if self.failed_vms.borrow().contains(vm) {
                Ok(VmState::Failed)
            } else if self.active_vms.borrow().contains(vm) {
                Ok(VmState::Active)
            } else {
                Ok(VmState::Inactive)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn test_substitute_replaces_token() {
        assert_eq!(
            substitute(&s(&["a", "{vm}", "b{vm}c"]), "x"),
            s(&["a", "x", "bxc"])
        );
    }

    #[test]
    fn test_substitute_no_token_is_identity() {
        assert_eq!(substitute(&s(&["a", "b"]), "x"), s(&["a", "b"]));
    }

    /// `echo` is used as a stand-in status command; it prints the token jig
    /// must interpret. The state command's exit code is ignored.
    fn echo_status_manager(token: &str) -> CommandVmManager {
        CommandVmManager::new(s(&["true"]), s(&["true"]), s(&["echo", token]))
    }

    #[test]
    fn test_state_maps_active() {
        assert_eq!(
            echo_status_manager("active").state("vm").unwrap(),
            VmState::Active
        );
    }

    #[test]
    fn test_state_maps_failed() {
        assert_eq!(
            echo_status_manager("failed").state("vm").unwrap(),
            VmState::Failed
        );
    }

    #[test]
    fn test_state_unknown_token_is_inactive() {
        assert_eq!(
            echo_status_manager("something-else").state("vm").unwrap(),
            VmState::Inactive
        );
    }

    #[test]
    fn test_state_empty_output_is_inactive() {
        // `true` produces no output → Inactive.
        let mgr = CommandVmManager::new(s(&["true"]), s(&["true"]), s(&["true"]));
        assert_eq!(mgr.state("vm").unwrap(), VmState::Inactive);
    }
}
