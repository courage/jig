# Implementation Review: managed-benches

**Reviewer**: Mara Bos
**Date**: 2026-05-18

---

My focus is on concurrency correctness: the locking protocol, the intent log
system, signal handling, and the atomicity properties of state transitions. This
tool manages shared mutable state (filesystem, symlinks, systemd units) across
potentially concurrent invocations, so getting the concurrency story right is
essential.

## 1. The intent log is a global singleton

There is a single intent file at `<root>/.intent`. Every operation that writes
an intent log (create, destroy, attach, detach) writes to this same file. This
means:

- If `bench create foo` and `bench create bar` run concurrently, they both
  write to `.intent`. The second write clobbers the first. If the first
  operation crashes after its intent was overwritten, recovery has no record
  of it.

- If `bench attach` (which holds the global lock) and `bench create` (which
  does not acquire the global lock) run concurrently, they write to the same
  intent file without coordinating.

The intent log is supposed to enable crash recovery. A crash recovery mechanism
that is itself vulnerable to concurrent corruption does not provide the safety
it promises.

**Fix:** Make intent logs per-operation. Use a file named
`.intent.<operation>-<bench>-<pid>` or similar. On startup, scan for all
`.intent.*` files with dead PIDs. This allows concurrent operations to each have
their own recovery record.

Alternatively, hold a lock before writing the intent. But this creates ordering
constraints (which lock? the global lock? what about operations that do not need
the global lock?). Per-operation intent files are simpler.

## 2. `check_stale_intent` has a TOCTOU race

```rust
pub fn check_stale_intent(root: &Path) -> Result<Option<IntentLog>, BenchError> {
    let path = root.join(INTENT_FILE);
    if !path.exists() {
        return Ok(None);
    }
    let content = std::fs::read_to_string(&path)?;
    let intent: IntentLog = toml::from_str(&content)?;
    if process_alive(intent.pid) {
        return Ok(None);
    }
    Ok(Some(intent))
}
```

Between reading the file and checking `process_alive`, another bench process
could have:
1. Started, written a new intent (overwriting the one we just read)
2. Completed, cleared the intent

Now we have an `IntentLog` that refers to an operation that completed
successfully, and `recover` will undo it. For example: we read an attach
intent, the attach completes and the intent is cleared, a new unrelated intent
is written and then cleared, and then we call `recover` on the old attach
intent — which removes the symlink and stops the VM for a completed, successful
attachment.

In practice, the timing window is small because the check happens at startup
before any user command runs. But if two bench processes start simultaneously
(e.g., from a script), the race is real.

**Fix:** Hold the global lock during intent recovery. Or use per-operation
intent files (see item 1) and delete the intent file atomically as part of
recovery, so a second recoverer finds no file to recover.

## 3. The signal handler is not safe

```rust
ctrlc::set_handler(move || {
    if let Ok(Some(stale_intent)) = intent::check_stale_intent(&config_clone.root) {
        let _ = intent::recover(&config_clone.root, &config_clone, &stale_intent);
    }
    std::process::exit(130);
})?;
```

The `ctrlc` crate on Unix registers a signal handler that sets an `AtomicBool`
and then calls the handler on a separate thread. So the handler function itself
is not running in signal context. Good — the file I/O is technically safe.

But `std::process::exit(130)` is not safe to call from an arbitrary thread. It
runs the process's registered atexit handlers and drops global statics, which
can interact with state in the main thread. If the main thread is in the middle
of writing a file (holding a `File` handle), and the signal handler thread calls
`exit`, the `File`'s `Drop` runs on the signal thread, potentially racing with
the main thread's writes.

Worse: the recovery code in the signal handler can run `systemctl stop` via
`exec::systemctl::stop_vm`, which spawns a subprocess and waits for it. If the
main thread is also running `systemctl` (e.g., we are in the middle of
`attach`, which calls `start_vm`), you now have the signal handler trying to
stop a VM while the main thread is trying to start it — on the same VM. The
global lock is held by the main thread, but the signal handler does not acquire
it (and should not, because that would deadlock).

**Fix:** The signal handler should do the minimum:

```rust
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

ctrlc::set_handler(|| {
    INTERRUPTED.store(true, Ordering::Relaxed);
})?;
```

Then check `INTERRUPTED` at safe cancellation points:

```rust
fn check_interrupted() -> Result<(), BenchError> {
    if INTERRUPTED.load(Ordering::Relaxed) {
        return Err(BenchError::Interrupted);
    }
    Ok(())
}
```

Place cancellation checks between major steps in attach/detach/create. If the
operation is interrupted between steps, perform cleanup in the normal execution
path where the locks are correctly held. If the process is killed before cleanup
completes, the intent log handles recovery on next startup.

## 4. The shelve/attach race

The `shelve` command:

1. Acquires per-bench lock
2. Reads metadata, verifies state is active
3. Checks no VM attached (reads symlinks)
4. Clears ephemeral data
5. Writes `state = "shelved"` to metadata

The `attach` command:

1. Acquires global lock
2. Acquires per-bench lock
3. Reads metadata; if shelved, activates
4. Checks VM not attached to another bench
5. Writes intent
6. Stops VM, creates symlink, clears ephemeral, starts VM

These two command acquire **different lock sets**. `shelve` holds only the
per-bench lock. `attach` holds the global lock AND the per-bench lock.

Consider this interleaving:

1. `bench shelve my-bench` acquires per-bench lock
2. `bench shelve my-bench` checks VM attachment: no symlink found. Proceeds.
3. `bench attach my-bench vm-1` acquires global lock
4. `bench attach my-bench vm-1` tries to acquire per-bench lock — **blocked**

OK, this one is actually safe. The per-bench lock prevents attach from
proceeding while shelve is in progress. Good.

But what about `shelve` and a concurrent `detach`? Detach acquires the global
lock first, then the per-bench lock. If shelve holds the per-bench lock and
detach holds the global lock, we have a potential deadlock:

- Thread A (`shelve`): holds per-bench lock, calls `find_vm_for_bench` which
  reads the mount directory (not locked)
- Thread B (`detach`): holds global lock, tries to acquire per-bench lock
  — blocked

This is not a deadlock (shelve does not need the global lock to proceed). But
the lock ordering is inverted: attach acquires global-then-bench, shelve
acquires only bench. If shelve ever needs the global lock in the future, you
will have a deadlock.

**Recommendation:** Establish a strict lock ordering: global lock first, then
per-bench lock. Any operation that needs to check VM attachment state should
acquire the global lock, even if it only reads symlinks. This prevents the
shelve-while-attaching race and ensures no future deadlock.

Currently, `create` and `shelve` do not acquire the global lock but they
interact with VM-related state (create writes the intent log; shelve checks
attachment). They should at minimum acquire the global lock as a shared (read)
lock, with attach/detach acquiring it exclusively.

## 5. `process_alive` and PID reuse

```rust
fn process_alive(pid: u32) -> bool {
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid as i32),
        None,
    )
    .is_ok()
}
```

`kill(pid, 0)` checks if a process with that PID exists. But PIDs are reused.
If the original bench process (PID 12345) crashes, and a new unrelated process
takes PID 12345, `process_alive` returns `true` and the stale intent is treated
as "still in progress." The stale intent is never recovered.

On Linux, PIDs are allocated sequentially and wrap around at `pid_max` (default
32768, configurable up to 4194304). On a busy system, PID reuse can happen
within seconds.

**Fix:** Store the process start time alongside the PID in the intent log. On
Linux, you can read `/proc/<pid>/stat` to get the start time (field 22,
`starttime`, in clock ticks since boot). Compare the stored start time with the
current start time of the PID — if they differ, the PID was reused.

Or, simpler: use a random UUID per intent log entry. The recovering process
does not need to verify the PID; it just needs to know that the intent is stale.
If the intent file exists and the lock associated with the operation is not held,
the operation did not complete. Check the lock instead of the PID.

## 6. `FileLock` correctness

The `FileLock` implementation is correct. It wraps `nix::fcntl::Flock<File>`,
which calls `flock(fd, LOCK_EX | LOCK_NB)` on construction and `flock(fd,
LOCK_UN)` on drop. The Rust ownership model ensures the lock is held for
exactly the lifetime of the `FileLock` value. Good.

One subtlety: `flock` locks are per open-file-description, not per file. Two
`FileLock` instances on the same path from the same process will reference
different open-file-descriptions (each `OpenOptions::new().open()` creates a
new one), so they do **not** share lock state. This means a single process
cannot accidentally acquire the same lock twice through `FileLock`. The unit
test `test_lock_acquire_and_release` validates this correctly.

However: `flock` locks are inherited across `fork`. If the bench tool were to
`fork` (it does not currently, but `Command::spawn` on Unix uses
`posix_spawn` or `fork+exec`, and `exec` releases `flock` locks), the child
process would not inherit the lock. This is correct behavior — `exec` closes
the file descriptor (since `O_CLOEXEC` is set by Rust's `File::open` by
default). No issue here, but worth documenting the assumption.

The shared lock implementation (`try_acquire_shared`) opens the lock file with
`.write(true)`. This is necessary because `flock` requires the file descriptor
to be writable only for exclusive locks, but having shared lock holders open with
write permission means they *could* acquire an exclusive lock on the same
descriptor later (via `Flock::lock` with a different arg). The `FileLock` API
does not expose this, so it is fine in practice.

## 7. Atomic symlink correctness

```rust
pub fn atomic_symlink(target: &Path, link_path: &Path) -> Result<(), BenchError> {
    let temp = link_path.with_extension(".tmp");
    let _ = std::fs::remove_file(&temp);
    std::os::unix::fs::symlink(target, &temp)?;
    std::fs::rename(&temp, link_path)?;
    Ok(())
}
```

This is correct: `symlink` creates at a temp path, `rename` atomically replaces
the target. This avoids the `ln -sf` TOCTOU that was flagged in the design
review.

**One bug:** `link_path.with_extension(".tmp")` does not append `.tmp` — it
*replaces* the existing extension. If `link_path` is
`/var/lib/bench-mounts/my-vm.test`, the temp path is
`/var/lib/bench-mounts/my-vm.tmp`, not `/var/lib/bench-mounts/my-vm.test.tmp`.

If two VMs have names `my-vm.foo` and `my-vm.bar`, they produce the same temp
path `my-vm.tmp`, and concurrent `atomic_symlink` calls for different VMs race
on the temp file.

**Fix:** Append `.tmp` instead of replacing the extension:

```rust
let mut temp_name = link_path.as_os_str().to_owned();
temp_name.push(".tmp");
let temp = PathBuf::from(temp_name);
```

Or use a temp path with a unique suffix:

```rust
let temp = link_path.with_file_name(format!(
    ".{}.tmp.{}",
    link_path.file_name().unwrap().to_string_lossy(),
    std::process::id(),
));
```

In practice, VM names in NixOS microvm configs likely do not contain dots, so
this is unlikely to bite you today. But it is a latent bug.

## 8. `write_intent` is not atomic

```rust
pub fn write_intent(root: &Path, intent: &IntentLog) -> Result<(), BenchError> {
    let path = root.join(INTENT_FILE);
    let content = toml::to_string(intent)?;
    let mut file = File::create(&path)?;
    file.write_all(content.as_bytes())?;
    file.sync_all()?;
    Ok(())
}
```

`File::create` truncates the file to zero bytes. If the process crashes between
`create` (truncation) and `write_all`, the intent file is empty. On next
startup, `check_stale_intent` reads an empty string, tries to parse it as TOML,
and gets a parse error. The error is caught and logged as a warning, so it is
not fatal — but the intent for the crashed operation is lost.

Use write-to-temp-then-rename, same as for metadata. Or use
`File::create(temp_path)` + `write_all` + `sync_all` + `rename(temp, path)`.

## 9. No `fsync` on parent directory

After `atomic_symlink` and `write_meta`, the operations do not `fsync` the
parent directory. On Linux, `rename` guarantees atomicity but not durability.
If the system crashes (power failure, kernel panic) after `rename` returns but
before the directory entry is flushed to disk, the rename may be lost.

For metadata writes, this means a power failure after `write_meta` could result
in either the old content or the new content being present on reboot — but not
a corrupt intermediate state. This is acceptable.

For intent log writes, the situation is more nuanced: if the intent write is
not durable, a crash shortly after could leave no intent file on disk, defeating
the crash recovery purpose.

The `sync_all` call in `write_intent` syncs the file data but not the directory
entry. To ensure durability, also `fsync` the parent directory:

```rust
let parent = File::open(path.parent().unwrap())?;
parent.sync_all()?;
```

This is a belt-and-suspenders measure. Whether you need it depends on your
durability requirements. For a tool managing VM state, I would include it.

## 10. `clear_directory` is not atomic

```rust
pub fn clear_directory(dir: &Path) -> Result<(), BenchError> {
    // ...
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}
```

If the process crashes midway through clearing a directory (e.g., during
`shelve`), the directory is partially cleared. On the next run, the metadata
says `state = "shelved"` but the ephemeral directory is half-populated. This is
probably harmless (ephemeral data is by definition disposable), but the
inconsistency could confuse a `bench doctor` check.

Also, `entry.path().is_dir()` follows symlinks. If the ephemeral directory
contains a symlink to a directory, `remove_dir_all` will be called on the
symlink, which deletes the symlink itself (not the target). This is correct
behavior. But `is_dir()` returns `true` for a symlink to a directory, which
means the code takes the `remove_dir_all` branch. Since `remove_dir_all` on
a symlink removes the symlink (not the target), this is fine. But
`std::fs::remove_file` also removes symlinks, and it would be clearer to check
`path.is_symlink()` first. Or simply use `remove_dir_all` for everything — it
handles regular files too (by returning an error, which is not what you want).

The cleanest approach: use `remove_file` for non-directories and
`remove_dir_all` for directories, but use `path.symlink_metadata()?.is_dir()`
instead of `path.is_dir()` to avoid following symlinks.

## Summary

The concurrency model is reasonable for a single-user CLI tool but has real
gaps that would manifest under concurrent usage:

1. **Global singleton intent log** — concurrent operations clobber each other's
   recovery records. Per-operation intent files fix this.
2. **Signal handler runs recovery and exits** — should only set a flag; cleanup
   belongs in the main path.
3. **PID-based liveness check is vulnerable to PID reuse** — use lock state
   or add a start-time check.
4. **`atomic_symlink` temp path collision** — `with_extension` replaces, does
   not append. Use a unique temp path.
5. **Non-atomic `write_intent` and `write_meta`** — both vulnerable to crash
   during write. Use write-to-temp-then-rename.
6. **No strict lock ordering** — currently safe, but fragile. Establish
   global-first, bench-second ordering for all operations.

The locking implementation itself (`FileLock` wrapping `Flock<File>`) is
correct and well-tested. The `RollbackGuard` pattern is good. The overall
approach — intent log + crash recovery on startup + flock-based concurrency
control — is sound. The issues are in the implementation details of these
mechanisms, not in the mechanisms themselves.
