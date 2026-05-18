# Implementation Review: managed-benches

**Reviewer**: Bryan Cantrill
**Date**: 2026-05-18

---

Let me start by acknowledging what has been done well, because there is a lot
here that directly addresses the concerns I raised in my design review. Then
I will tell you where the implementation still falls short.

## What the design review asked for, and what was delivered

**Item 1: Per-VM lock.** Adopted. The implementation uses a global lock at
`<root>/.lock` for attach/detach. `attach.rs:53` and `detach.rs:52` both
acquire this lock before proceeding. This prevents two concurrent attaches
from racing on the same VM. Correctly implemented.

**Item 2: Symlink verification.** Adopted. The `vm` field was removed from
metadata entirely. `helpers::scan_vm_attachments` reads symlinks to determine
attachment state. `status.rs` checks `systemctl is-active` to detect stale
attachments. The symlink is the single source of truth. This was the right
call.

**Item 5: Error messages with what/why/what-to-do.** Excellent. Every
`BenchError` variant includes remediation:

```
Bench "my-feature" has VM vm-1 attached.
Detach first: bench detach my-feature
```

This is the error message standard I asked for. The implementation delivers it
consistently across all variants. Well done.

**Item 6: Machine-readable output.** Adopted. `--format json` works on all
commands via the `CommandOutput` trait. The JSON includes an `error.kind` field
for programmatic error handling. Good.

**Item 7: Atomic TOML writes.** **Not implemented.** More on this below.

**Item 8: Source repo locking.** Adopted. `lock::source_repo_lock_path` creates
a lock file at `<source>/.git/bench-merge.lock`. The temp remote name is unique
per invocation (`bench-merge-<name>-<pid>`). Both concerns from my review are
addressed.

**Item 9: Unmerged work warnings.** Adopted. `destroy.rs:49-69` checks for
workspace directories and refuses to destroy unless `--force` is passed.

**Item 10: Activity timestamps.** Adopted. `last_active` and `last_merged` are
in the metadata schema and updated appropriately.

**New item from design review: Intent log / crash recovery.** Adopted. This was
the "belt-and-suspenders" mechanism I asked for, and it is implemented. The
intent log records the in-flight operation, the PID, and the phase. On startup,
if a stale intent is found (PID no longer alive), recovery runs automatically.
This is the right approach.

**New item: `bench doctor`.** Adopted. The implementation checks for orphaned
data directories, orphaned metadata, broken symlinks, stale attachments, and
stale intent logs. This is the consistency check I wanted.

So: of the ten items I asked for, eight are implemented. That is a good hit
rate. Now let me talk about the two gaps and the new issues I see in the
implementation.

## 1. Metadata writes are still not atomic

I asked for write-to-temp-and-rename for TOML files. The implementation does
not do this:

```rust
// helpers::write_meta (mod.rs:84)
std::fs::write(&paths.meta_file, content).map_err(|e| BenchError::Io {
    context: format!("writing metadata for bench \"{}\"", name),
    source: e,
})?;
```

`std::fs::write` truncates and rewrites the file in place. If the process is
killed between truncation and write completion, the metadata file is empty or
partial. The next `read_meta` call will fail with a parse error. The bench
still exists (data directory is intact) but the tool cannot read its metadata.
The user must manually reconstruct the TOML file or lose the bench.

The fix is trivial and I described it in my first review. I described it again
here because it is the single most important correctness issue in the
implementation and it remains unaddressed.

## 2. The intent log is a shared global resource

The intent log is a single file at `<root>/.intent`. Every operation writes to
it. This means:

**Concurrent operations clobber each other.** `bench create foo` writes an
intent. Concurrently, `bench create bar` writes an intent. The second write
overwrites the first. If `bench create foo` crashes, its intent is gone.

This is a real scenario. Consider a script that creates multiple benches:

```bash
bench create feature-a --repo ... &
bench create feature-b --repo ... &
wait
```

The two creates run concurrently. They do not conflict on any lock (create
does not acquire the global lock). But they both write to `.intent`, and one
will lose.

**Fix:** Use per-operation intent files. Name them with the bench name and PID:
`.intent.create.feature-a.12345`. On startup, scan for all `.intent.*` files
with dead PIDs.

## 3. `bench doctor` diagnoses but does not repair

The doctor command is read-only:

```rust
pub fn run(config: &Config, format: &OutputFormat) -> Result<(), BenchError> {
    let mut issues = Vec::new();
    // ... collect issues ...
    let output = DoctorOutput { issues };
    output.print(format);
    Ok(())
}
```

It reports problems but does not fix them. This is acceptable for a first
version, but it means the operator still has to manually resolve every issue.
For the most common issues, automated repair is straightforward:

- **Stale intent log:** The doctor finds stale intents. It should offer to
  recover them (it already knows how — `intent::recover` exists).
- **Orphaned data directories:** Suggest or perform deletion (with
  confirmation).
- **Stale symlinks:** Suggest or perform removal.

At minimum, add a `--fix` flag that automatically resolves the issues that can
be resolved safely. The doctor already has the diagnostic logic; it just needs
an action branch.

## 4. Structured logging: implemented, but with no correlation

The logging system is well-configured:

```rust
// logging.rs
let file_appender = tracing_appender::rolling::daily(&log_dir, "bench.log");
let file_layer = tracing_subscriber::fmt::layer()
    .json()
    .with_writer(file_appender);
```

JSON structured logs to a daily rolling file. This is exactly what I asked for.
Commands log their major actions:

```rust
tracing::info!(bench = name, vm = vm_name, "VM attached to bench");
```

Good. But there is no operation correlation. If I look at the log file, I see
a sequence of events from multiple bench invocations interleaved. There is no
way to group "these five log lines came from the same `bench attach` call."

**Fix:** Generate a random operation ID at the start of each invocation and
include it in every log span:

```rust
let op_id = uuid::Uuid::new_v4().to_string();
let span = tracing::info_span!("bench", op_id = %op_id);
let _guard = span.enter();
```

Now every log line from a single invocation shares an `op_id`. When debugging
"what happened to my-feature at 2 AM," you can filter by bench name to find the
relevant operation, then filter by `op_id` to see every step of that operation.

## 5. The destroy command deletes its own lock file

```rust
// destroy.rs:37-38
let lock_path = lock::bench_lock_path(&config.root, name);
let _lock = FileLock::try_acquire(&lock_path)?;

// ... later ...
// destroy.rs:99
let _ = std::fs::remove_file(&lock_path);
```

The command acquires an exclusive lock on the lock file, then deletes the lock
file while still holding the lock. On Linux, `flock` locks are on the
open-file-description, not the filesystem path. Deleting the file while the
lock is held is technically fine — the lock remains valid because the file
descriptor is still open. But any *new* process that tries to lock the same path
will create a *new* file, which is a different inode, so the lock provides no
mutual exclusion against the destroy that is still in progress.

In practice this is unlikely to matter — the bench is being destroyed, so
concurrent operations on it are already undefined. But it is sloppy. Either
delete the lock file *after* dropping the lock (move it after the `_lock`
goes out of scope), or do not delete it at all and let `bench doctor` clean up
stale lock files.

## 6. `bench destroy` reads meta before acquiring the lock

```rust
// destroy.rs:34
let _meta = helpers::read_meta(&config.root, name)?;

// destroy.rs:37-38
let lock_path = lock::bench_lock_path(&config.root, name);
let _lock = FileLock::try_acquire(&lock_path)?;
```

The metadata is read *before* the lock is acquired. Between the read and the
lock acquisition, another process could modify or delete the metadata. This
is a TOCTOU: the destroy command validates that the bench exists, then acquires
the lock, but the bench might have been destroyed by a concurrent process in
the window between.

In practice, this is unlikely (you would have to run two destroys on the same
bench simultaneously). But the fix is trivial: acquire the lock first, then
read the metadata.

The attach command gets this right — it acquires the global lock and per-bench
lock before reading metadata.

## 7. Error context in `create.rs`

```rust
std::fs::create_dir_all(&cache_dir).map_err(|e| BenchError::Io {
    context: format!("creating repo cache directory"),
    source: e,
})?;
```

The context string says "creating repo cache directory" but does not include the
path. Compare with the other error contexts in the same file:

```rust
context: format!("creating directory tree for bench \"{}\"", name),
```

This one includes the bench name, which helps. The cache directory error should
include the path:

```rust
context: format!("creating repo cache directory {}", cache_dir.display()),
```

This pattern appears in a few places. Every error context that involves a path
should include the path. The operator should never have to guess which
directory the error is about.

## 8. The `shelve` command does not acquire the global lock

I noted in my three-tool review that there is a conceptual race between shelve
and attach. Looking at the implementation:

- `shelve` acquires per-bench exclusive lock, checks VM attachment via
  `find_vm_for_bench` (reads symlinks without global lock), clears ephemeral,
  writes metadata.
- `attach` acquires global lock, acquires per-bench lock, etc.

Because `attach` acquires the per-bench lock, it will block if shelve is
running. And because shelve acquires the per-bench lock, it will block if
attach holds it. So the mutual exclusion is maintained — but only because
attach happens to acquire the per-bench lock early in its sequence.

This is fragile. If anyone reorders the lock acquisition in `attach` (e.g.,
moves the per-bench lock acquisition to after the symlink creation for
"performance"), the race opens up. The correctness of shelve depends on an
implementation detail of attach that is not documented or enforced.

**Fix:** Have shelve acquire the global lock as well. Or document the lock
ordering as a module-level invariant with a comment that explains the
dependency.

## 9. `scan_vm_attachments` does not validate symlink targets

```rust
pub fn scan_vm_attachments(config: &Config) -> Result<HashMap<String, String>, BenchError> {
    // ...
    if let Ok(target) = std::fs::read_link(&path) {
        if let Some(bench_name) = target.file_name().and_then(|n| n.to_str()) {
            if let Some(vm_name) = path.file_name().and_then(|n| n.to_str()) {
                map.insert(bench_name.to_string(), vm_name.to_string());
            }
        }
    }
    // ...
}
```

The function extracts the bench name from the symlink target's filename. It
does not verify that the target actually points into the bench data directory.
A symlink at `/var/lib/bench-mounts/vm-1` pointing to `/tmp/not-a-bench/foo`
would be scanned, and the function would report that bench "foo" is attached
to vm-1.

This is the metadata/reality divergence I warned about in my design review.
The symlink is the source of truth — but only if it actually points to a valid
bench data directory. The scan should verify:

```rust
if target.starts_with(&config.root.join("data")) {
    // valid bench attachment
}
```

`bench doctor` does check for symlinks pointing to non-bench directories. But
the regular scan used by all other commands does not. A stray symlink in the
mount directory could cause confusing behavior.

## Summary

The implementation addresses most of the design review concerns well. The error
handling is excellent. The intent log and crash recovery system exist. The
doctor command exists. The locking model is basically sound.

The outstanding issues, in priority order:

1. **Atomic metadata writes** — still not implemented. This is a data
   corruption vector. Trivial fix.
2. **Singleton intent log** — concurrent operations clobber each other's
   recovery records. Use per-operation intent files.
3. **No log correlation** — operation ID needed for debugging interleaved
   operations.
4. **Doctor does not repair** — add `--fix` for automatable issues.
5. **Symlink target validation** — scan_vm_attachments should verify targets
   point into the bench data directory.
6. **Lock ordering not documented** — the correctness of shelve depends on
   attach's lock ordering, which is implicit.

This is a solid first implementation. The error messages alone put it ahead of
most system tools I have used. The gap between "solid first implementation" and
"tool I would trust to manage production agent workloads at 2 AM" is items 1
and 2 above. Fix those and you are in good shape.
