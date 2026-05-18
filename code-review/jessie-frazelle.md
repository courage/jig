# Implementation Review: managed-benches

**Reviewer**: Jessie Frazelle
**Date**: 2026-05-18

---

In my design review I focused on the systems-level details: virtiofsd behavior,
symlink semantics, UID mapping, systemd integration. Now I get to see how those
concerns translated into code. The implementation addresses several items well
and introduces a few new issues worth discussing.

## 1. Atomic symlink: correctly implemented, one bug

The design review asked for `symlink()` + `rename()` instead of `ln -sf`. The
implementation delivers:

```rust
pub fn atomic_symlink(target: &Path, link_path: &Path) -> Result<(), BenchError> {
    let temp = link_path.with_extension(".tmp");
    let _ = std::fs::remove_file(&temp);
    std::os::unix::fs::symlink(target, &temp)?;
    std::fs::rename(&temp, link_path)?;
    Ok(())
}
```

This is the correct pattern. `rename` is atomic on POSIX. No window where the
link path is absent. Good.

**The bug:** `with_extension(".tmp")` replaces the extension instead of
appending. For a link path `/var/lib/bench-mounts/my-vm`, there is no
extension, so `with_extension(".tmp")` produces
`/var/lib/bench-mounts/my-vm.tmp`. Fine. But for a link path like
`/var/lib/bench-mounts/vm-1.internal`, it produces
`/var/lib/bench-mounts/vm-1.tmp` — the `.internal` is replaced, not preserved.

Two concurrent `atomic_symlink` calls for `vm-1.foo` and `vm-1.bar` would race
on the same temp path `vm-1.tmp`. The `remove_file` at the top of the function
would delete the other operation's temp symlink.

In practice, microvm names in NixOS configurations typically do not contain dots.
But the fix is trivial: construct the temp path by appending rather than
replacing:

```rust
let temp = link_path.with_file_name(format!(
    "{}.tmp",
    link_path.file_name().unwrap().to_string_lossy()
));
```

## 2. systemd integration: much improved

The design review flagged that `systemctl start/stop` was treated as a reliable
function call. The implementation addresses this:

**Timeouts:** `run_with_timeout` in `exec.rs` spawns the process and polls with
a 30-second timeout. If the timeout expires, it kills the child. This addresses
the "systemctl hangs" concern.

**Post-start verification:** `start_vm` calls `verify_active`, which polls
`is-active` up to 5 times with 1-second sleeps:

```rust
fn verify_active(vm_name: &str) -> Result<(), BenchError> {
    for _ in 0..5 {
        if is_active(vm_name)? {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err(BenchError::VmStartFailed { ... })
}
```

This is exactly what I wanted — do not trust `systemctl start`'s exit code
alone. Verify the unit actually reached active state.

**Issues remaining:**

- **`is_active` does not distinguish states.** `systemctl is-active` returns
  "active", "inactive", "failed", "activating", "deactivating", etc. The
  current code just checks `success()` (exit code 0 = active). But a unit in
  "activating" state means it is still starting. The verification loop should
  distinguish "not yet active" from "failed" — if the unit is in "failed" state
  on the first check, there is no point polling four more times.

  ```rust
  fn unit_state(vm_name: &str) -> Result<String, BenchError> {
      let output = run_unchecked("systemctl", &["is-active", &unit], None)?;
      Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
  }
  ```

  Then in `verify_active`, exit immediately if state is "failed".

- **`stop_vm` does not verify the unit stopped.** `start_vm` calls
  `verify_active` after starting. `stop_vm` does not verify the unit reached
  "inactive". A stop can time out (e.g., virtiofsd is hung processing I/O),
  and the timeout in `run_with_timeout` will kill `systemctl` — but the VM unit
  may still be running. The detach flow then proceeds to remove the symlink,
  potentially pulling the rug from under a still-running virtiofsd.

  Add a `verify_inactive` check after `stop_vm`, or at minimum check
  `is_active` and error if the unit is still running.

- **virtiofsd health is not checked.** `bench status` checks whether
  `microvm@<vm>.service` is active. It does not check whether
  `microvm-virtiofsd@<vm>.service` is healthy. If virtiofsd crashes but the
  VM continues running, `bench status` shows the VM as active. The agent inside
  the VM is getting EIO on every filesystem operation, but the bench tool sees
  nothing wrong.

  Add a check for the virtiofsd unit:

  ```rust
  let virtiofsd_unit = format!("microvm-virtiofsd@{vm_name}.service");
  let virtiofsd_active = run_unchecked("systemctl", &["is-active", &virtiofsd_unit], None)?;
  ```

  If virtiofsd is not active but the VM is, report it as a problem.

## 3. Ephemeral is cleared on attach — good

The design review requested this:

> I would recommend clearing ephemeral on attach as well, not just on
> deactivate.

The implementation does it at `attach.rs:119`:

```rust
// 9. Clear ephemeral contents
crate::fs::clear_directory(&paths.ephemeral)?;
```

This happens after the symlink is created and before the VM is started. No stale
ephemeral data from a previous session reaches the new agent. Correct.

## 4. No UID/permission checks

The design review flagged that the UID mapping between host and guest is an
implicit assumption. The implementation does not validate or document this.

Specific concerns:

- **mount_dir permissions.** `attach.rs:111` creates the mount directory with
  `create_dir_all`. The default permissions are 0o755. On a multi-user system,
  any user can read the symlinks (and therefore discover which benches are
  attached to which VMs). More importantly, any user with write permission to
  `/var/lib/bench-mounts/` can create or modify symlinks, potentially hijacking
  a VM attachment. The mount directory should be created with restrictive
  permissions (0o700), or the tool should verify permissions at startup.

- **meta directory permissions.** The meta directory contains TOML files with
  bench configuration. There is no permission check. Any user who can read
  these files can see bench names, descriptions, and source repo paths.

- **virtiofsd UID mapping.** The implementation does not set or check any
  UID mapping. Files created by agents inside the VM will be owned by whatever
  UID the agent process runs as in the guest. If this does not match the host
  user's UID, the host user cannot read or modify agent-created files without
  elevated privileges. This should at minimum be documented in a README or
  operational guide.

## 5. `reflink_copy` cleanup gap

```rust
pub fn reflink_copy(src: &Path, dst: &Path) -> Result<CopyResult, BenchError> {
    let reflink_result = Command::new("cp")
        .args(["--reflink=always", "-a"])
        .arg(src).arg(dst)
        .output()?;

    if reflink_result.status.success() {
        return Ok(CopyResult::Reflinked);
    }

    // Fall back to --reflink=auto
    let auto_result = Command::new("cp")
        .args(["--reflink=auto", "-a"])
        .arg(src).arg(dst)
        .output()?;
```

When `cp --reflink=always` fails, the destination may be in an inconsistent
state. `cp -a` creates the destination directory and starts copying. If the
reflink ioctl fails partway through, `cp` exits with an error but the
partially-created destination remains. The second `cp --reflink=auto` then
encounters the existing destination directory.

`cp -a` with an existing destination directory copies *into* it rather than
*replacing* it, producing a nested structure like `dst/basename(src)/...`
instead of `dst/...`.

**Fix:** Remove `dst` between the two `cp` invocations:

```rust
if !reflink_result.status.success() {
    let _ = std::fs::remove_dir_all(dst);
    // then try --reflink=auto
}
```

Or skip the two-phase approach entirely: use `--reflink=auto` as the single
invocation, and separately check filesystem type to determine if reflink was
used (via `statfs` and checking `f_type` for BTRFS_SUPER_MAGIC).

## 6. Detach does not verify symlink target

```rust
// detach.rs:91
let link_path = config.mount_dir.join(&vm_name);
if link_path.is_symlink() {
    std::fs::remove_file(&link_path)?;
}
```

The detach command removes the symlink without verifying that it points to the
correct bench's data directory. If the symlink was modified externally (by
another tool, by a manual operation, by a race condition), the detach command
removes it unconditionally. This could disconnect the wrong bench from its VM.

Compare with `attach.rs:73`, which correctly checks whether the VM is attached
to another bench before proceeding. The detach path should perform the same
validation:

```rust
let link_path = config.mount_dir.join(&vm_name);
if link_path.is_symlink() {
    let target = std::fs::read_link(&link_path)?;
    let expected_target = BenchPaths::new(&config.root, bench_name).data_dir;
    if target != expected_target {
        return Err(BenchError::Command {
            context: format!("detaching {} from {}", vm_name, bench_name),
            detail: format!(
                "Symlink {} points to {}, expected {}. Another bench may be attached.",
                link_path.display(), target.display(), expected_target.display()
            ),
        });
    }
    std::fs::remove_file(&link_path)?;
}
```

## 7. The Ctrl-C handler and recovery

The Ctrl-C handler reads intent files and runs recovery. As I noted in my design
review, this kind of work should not happen in a signal handler context. The
`ctrlc` crate does run the handler on a thread (not in the signal handler), so
the file I/O is safe. But the recovery code spawns subprocesses (`systemctl
stop`) which can take seconds. During that time:

- The user has pressed Ctrl-C and expects the tool to exit promptly.
- The handler is running `systemctl stop`, waiting up to 30 seconds.
- If the user sends another SIGINT, the default handler (which was replaced)
  does not fire.

The user's expectation after Ctrl-C is that the tool stops quickly. Running
recovery in the handler violates this expectation. Recovery should happen on
the next invocation (which it already does via `check_stale_intent` in `main`).

**Recommended approach:** The Ctrl-C handler should:
1. Set a flag (`AtomicBool`).
2. If the flag is already set (second Ctrl-C), call `process::abort()`.

The main execution path should check the flag between major steps and perform
cleanup normally.

## 8. `bench attach` auto-activates shelved benches

```rust
// attach.rs:64-70
if meta.bench.state == BenchState::Shelved {
    meta.bench.state = BenchState::Active;
    meta.bench.last_active = Some(Utc::now());
    helpers::write_meta(&config.root, bench_name, &meta)?;
    tracing::info!(bench = bench_name, "activated shelved bench for attachment");
}
```

In the three-tool design review, this was discussed as Option A (require
explicit activation) vs. Option B (auto-activate on bind). The monolithic
implementation chose Option B: attach implicitly activates a shelved bench.

I argued for Option A in my three-tool review — explicit state transitions are
better for operational clarity. The user should know that the bench is shelved
and make a deliberate decision to reactivate it. An error message like:

```
Error: Bench "my-feature" is shelved (since 2026-05-15T14:30:00Z).
Shelved benches have had ephemeral/ cleared.
To activate it first, run: bench activate my-feature
```

...gives the operator the information to decide whether to activate or destroy.
Auto-activation hides this decision.

This is not a bug — it is a design choice I disagree with. But if you keep
auto-activation, at minimum emit a warning (not just a `tracing::info`) that
is visible to the user in human mode:

```
warning: Bench "my-feature" was shelved. Activated for attachment.
```

## 9. No `activate` command

Related to the above: if a bench is shelved, the only way to activate it is to
run `bench attach`, which auto-activates. There is no standalone `bench
activate` command. If the user wants to activate a bench without immediately
attaching a VM (e.g., to inspect it, or to prepare it for later attachment),
they have no tool to do so.

Add a `bench activate <name>` command. It should:
1. Acquire the per-bench lock
2. Read metadata, verify state is shelved
3. Set state to active, update `last_active`
4. Write metadata

This is a few lines of code. Its absence means the only lifecycle transition
from shelved to active is through attach, which is an unnecessarily strong
coupling.

## 10. `fork` does not strip source repo jj state

```rust
// fork.rs:64
crate::fs::reflink_copy(&src_paths.data_dir, &new_paths.data_dir)?;
```

`fork` copies the entire data directory, including any jj workspace state. The
copied repos will have jj workspaces that reference paths in the *source*
bench's directory (jj workspaces include absolute paths in their `.jj/`
configuration). The forked bench will have jj state that is confused about its
own location.

The `create` command runs `jj git init --colocate` on fresh repos. The `fork`
command should either re-initialize jj state in the forked repos, or at minimum
warn that jj workspaces in the fork may need to be recreated.

## Summary

The implementation translates most of the design review concerns into working
code. The systemd integration is much more robust than the design specified
(timeouts, post-start verification). The atomic symlink is correct. The error
messages are excellent.

Key issues:

1. **`atomic_symlink` temp path collision** — `with_extension` replaces instead
   of appending. Latent bug for VM names with dots.
2. **`stop_vm` does not verify stopped state** — asymmetry with `start_vm`.
   Could leave running VMs with removed symlinks.
3. **No virtiofsd health check** — silent failure mode visible to user but
   invisible to the tool.
4. **`reflink_copy` does not clean up between attempts** — partial destination
   from failed reflink poisons the fallback copy.
5. **Detach does not verify symlink target** — could disconnect the wrong bench.
6. **Auto-activation on attach** — hides state transitions from the operator.
   Add a standalone `activate` command.
7. **Fork does not handle jj workspace paths** — forked repos have stale jj
   state.

The most important operational items are #2 (verify stop) and #3 (virtiofsd
check). These affect the tool's ability to accurately report system state,
which is the foundation of everything else.
