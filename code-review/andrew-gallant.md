# Implementation Review: managed-benches

**Reviewer**: Andrew Gallant (BurntSushi)
**Date**: 2026-05-18

---

I have spent a lot of time building CLI tools in Rust, and the first thing I
look for is whether the tool respects the contract between a CLI program and
its environment: stdin/stdout/stderr usage, exit codes, signal handling, and
subprocess management. This tool gets most of that right but has a few gaps
that would matter in production.

## 1. No integration tests

The `tests/` directory does not exist. The only tests are inline unit tests in
the source modules. Those tests cover the pure functions well — repo flag
parsing, config resolution, lock semantics, rollback guards. But they do not
test the actual CLI binary.

For a tool that manages system state (symlinks, systemd units, filesystem
trees), integration tests are essential. You want tests that:

1. Build the binary with `assert_cmd`
2. Run `bench create` in a temp directory with `--root` pointing to that dir
3. Verify the directory tree and TOML content were created correctly
4. Run `bench list` and verify the output
5. Run `bench destroy` and verify cleanup

You have `assert_cmd` and `predicates` in dev-dependencies but they are unused.
The infrastructure is there; the tests are not.

The most important integration test is the **rollback test**: run `bench create`
with a repo source that does not exist, and verify that the data directory is
cleaned up. This validates the `RollbackGuard` in the real binary, not just in
a unit test. The second most important is the **error message test**: run
commands that should fail and assert on the exact error text. Error messages
are part of your API; they should be tested.

You can test most commands without root or systemd by using the `VmManager`
trait — the `TestVmManager` already exists in `exec.rs`. The attach and detach
commands have `run_with_vm_manager` entry points. Factor the other commands
similarly and you can test the full lifecycle in a temp directory.

## 2. The `run` / `run_unchecked` API

```rust
pub fn run(cmd: &str, args: &[&str], cwd: Option<&Path>) -> Result<Output, BenchError>
```

This is the core subprocess function, and it has a few problems:

**No stderr capture on success.** The function returns `Output` on success,
which includes stderr. But callers universally call `.map(|_| ())` to discard
it. If a git command succeeds but prints warnings to stderr (which git does
frequently — "warning: remote HEAD refers to nonexistent ref"), those warnings
are silently swallowed. Consider logging stderr at `tracing::debug` level on
success so it is captured in the log file.

**No stdin control.** `Command::new(cmd)` inherits stdin from the parent
process by default. If a subprocess prompts for input (git prompting for
credentials, for example), the bench tool will hang with no indication of what
is happening. You should explicitly set `.stdin(Stdio::null())` for all
subprocesses to prevent this:

```rust
let mut command = Command::new(cmd);
command.args(args).stdin(std::process::Stdio::null());
```

**No environment sanitization.** Git behavior is heavily influenced by
environment variables: `GIT_DIR`, `GIT_WORK_TREE`, `GIT_CONFIG_GLOBAL`, etc.
If the user has any of these set, git commands run by the bench tool may behave
unexpectedly. Consider clearing git-related environment variables before
invoking git, or at minimum documenting that the bench tool inherits the
caller's environment.

## 3. The `run_with_timeout` polling loop

```rust
fn run_with_timeout(cmd: &str, args: &[&str], timeout_secs: u64) -> Result<(), BenchError> {
    // ...
    loop {
        match child.try_wait()? {
            Some(status) => { ... }
            None => {
                if start.elapsed() > timeout {
                    let _ = child.kill();
                    return Err(...);
                }
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
}
```

Polling with `try_wait` and `sleep(250ms)` works but is inefficient. It means
the tool takes up to 250ms longer than necessary to notice a process has exited.
For `systemctl start`, which typically completes in 1-3 seconds, this is fine.
But it is not great practice.

Better approaches:
- Use `child.wait()` with a timeout via spawning a thread or using
  `wait-timeout` crate
- Use `child.wait()` on a separate thread and join with a timeout

More importantly: after `child.kill()`, you do not `child.wait()`. This leaves
a zombie process. You should always `wait()` after `kill()`:

```rust
let _ = child.kill();
let _ = child.wait(); // reap the zombie
```

## 4. The `reflink_copy` function shells out to `cp` twice

```rust
// First try --reflink=always to detect support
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

This runs `cp` twice on non-btrfs filesystems: once with `--reflink=always`
(which fails), then with `--reflink=auto` (which does a full copy). For a large
repo, this means the full copy starts only after the first attempt fails, which
adds latency.

A simpler approach: just use `--reflink=auto` and detect whether reflink was
used by checking the filesystem type. Or accept that you cannot distinguish the
two cases and always use `--reflink=auto` with a single invocation, and check
filesystem type separately if you want to warn.

Also: the first `cp --reflink=always` on failure may leave a partial
destination directory. You should clean up `dst` between attempts:

```rust
if !reflink_result.status.success() {
    let _ = std::fs::remove_dir_all(dst); // clean up partial copy
    // then try --reflink=auto
}
```

## 5. stdout vs. stderr discipline

The tool generally gets this right: errors go to stderr (via `eprintln!` in
`BenchError::print`), success output goes to stdout (via `println!` in
`CommandOutput::print`). This is correct and allows piping: `bench list --format
json | jq .benches`.

But `tracing` log output goes to stderr (via `tracing_subscriber::fmt::layer`
with `stderr` writer). This means `BENCH_LOG=debug bench list 2>/dev/null` will
suppress both logs and errors. If the user redirects stderr to discard debug
noise, they also lose error messages.

Consider separating concerns: errors to stderr (as now), structured logs to the
file only (as now), and reserve stderr tracing for truly exceptional issues like
"cannot write to log file." The current `warn` default level is reasonable, but
any log output to stderr pollutes the error channel.

In JSON mode, you already suppress stderr logging (`OutputFormat::Json => None`
for the stderr layer). This is correct — JSON consumers expect clean
stdout/stderr. Apply the same discipline to human mode: if the command fails,
print the error to stderr. Do not also print tracing output to stderr unless
explicitly requested via `BENCH_LOG`.

## 6. Human output formatting

The `list` command produces a table:

```
NAME        STATE    VM        DESCRIPTION
my-bench    active   vm-1      Some description
```

This is decent for a first pass but has issues at scale:

- **No truncation.** If a description is 200 characters, the table breaks.
  Consider truncating to terminal width.

- **No color.** A `--color` flag (or `NO_COLOR` env var support) would help
  distinguish state values. "active" in green, "shelved" in yellow, "STALE" in
  red. The `termcolor` or `anstream` crates make this straightforward.

- **`_verbose` is unused.** The `--verbose` / `-v` flag is accepted but has no
  effect. In a verbose mode, you could show additional columns: created date,
  last active, disk usage, repo count. Currently these are only visible in
  `bench status`.

The `status` command output is well-structured. The stale VM detection
(`"VM: vm-1 (STALE — unit not active)"`) is good operational practice.

## 7. Signal handling is unsound

```rust
ctrlc::set_handler(move || {
    if let Ok(Some(stale_intent)) = intent::check_stale_intent(&config_clone.root) {
        let _ = intent::recover(&config_clone.root, &config_clone, &stale_intent);
    }
    std::process::exit(130);
})?;
```

The `ctrlc` crate calls this handler from a signal context (or a dedicated
signal thread, depending on platform). The handler:

1. Reads a file (`check_stale_intent` calls `fs::read_to_string`)
2. Parses TOML
3. Potentially runs `systemctl stop` (in `recover` -> `exec::systemctl::stop_vm`)
4. Deletes files
5. Calls `std::process::exit`

This is **far too much work for a signal handler.** On Unix, signal handlers
should only set a flag and return. `std::process::exit` in particular can
deadlock if another thread holds a lock that the `Drop` implementations need.

The `ctrlc` crate does run the handler on a separate thread (not in the signal
handler itself) on Unix, so the file I/O is technically safe. But
`std::process::exit` still runs destructors and can interact badly with locks.
And the recovery logic can fail in ways that are silently ignored (the `let _`
on `recover` and the `if let Ok(Some(...))` pattern).

A better approach:

1. Set an `AtomicBool` flag in the signal handler.
2. Check the flag at cancellation points (before starting each major step).
3. Run cleanup in the normal execution path, not the signal handler.

Or, at minimum, replace `std::process::exit` with
`std::process::abort()` to avoid destructor issues, and accept that recovery
will happen on the next run (which it already does via `check_stale_intent` in
`main`).

## 8. `compute_disk_usage` shells out to `du`

```rust
fn compute_disk_usage(data_dir: &Path) -> Option<String> {
    let output = Command::new("du")
        .args(["-sh"])
        .arg(data_dir)
        .output()
        .ok()?;
    // ...
}
```

This works but is slow for large directories. `du -sh` walks the entire tree.
For a bench with a large repo, this could take seconds. And it runs on every
`bench status` invocation with no way to skip it.

Consider:
- Making disk usage opt-in (`bench status --disk-usage`)
- Caching the result in metadata
- Using `fs2::available_space` for a quick check, and `du` only when requested

## 9. Shell completions

Good that this exists. `clap_complete` integration is correct.

One thing missing: the completions for `bench attach <bench> <vm>` cannot
complete the VM name dynamically (it would need to list systemd units matching
`microvm@*.service`). Similarly, `bench detach <bench>` cannot complete bench
names without querying the meta directory. These are dynamic completions that
clap_complete's static generation does not support. Consider documenting this
limitation, or implementing a `bench --generate-completions` mode that reads
the current state.

## 10. No `--dry-run` consistency

`bench merge` has `--dry-run`. No other destructive command does. I would
expect at minimum:

- `bench destroy --dry-run` — show what would be deleted
- `bench shelve --dry-run` — show what ephemeral data would be cleared
- `bench attach --dry-run` — show what systemd operations would be performed

Not all of these need to exist in v1, but the inconsistency is noticeable.

## 11. The `VmManager` trait is underused

The trait exists and `TestVmManager` is implemented, but no test actually uses
it. The `attach::run_with_vm_manager` and `detach::run_with_vm_manager` entry
points are available but there are no test functions that call them. This is a
testing seam that was built but never exercised.

Write at least one test per attach/detach path:
- Successful attach
- Attach when VM is already attached to another bench
- Attach when VM start fails (verify symlink cleanup)
- Successful detach
- Detach with stale symlink (VM already stopped)

These tests would run entirely in a temp directory with `TestVmManager` and
require no root privileges or systemd.

## Summary

This is a competent CLI implementation with good structural decisions: the
`CommandOutput` trait, the `VmManager` trait for testing, structured error
types with JSON output, the rollback guard pattern. The code is readable and
the module boundaries make sense.

The gaps are:

1. **No integration tests** — the biggest issue. Testing infrastructure exists
   (assert_cmd, VmManager trait) but is unused.
2. **Signal handler does too much** — recovery belongs in the main path, not
   a signal handler.
3. **Subprocess management** — missing stdin null, no zombie reaping after
   kill, no stderr logging on success.
4. **`reflink_copy` double invocation** — wasteful on non-btrfs, and the first
   failure may leave partial state.
5. **No color, no verbose output** — minor polish but affects usability.

I would prioritize the integration tests above everything else. The code is
correct to the extent I can tell from reading it, but "correct to the extent
I can tell from reading it" is the problem — tests are how you prove it.
