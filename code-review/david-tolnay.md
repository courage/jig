# Implementation Review: managed-benches

**Reviewer**: David Tolnay
**Date**: 2026-05-18

---

This is a well-structured 3,400-line Rust CLI. The module boundaries are clean,
the error handling is above average for a tool of this size, and the thiserror
usage is correct. But there are idiom issues, a few soundness concerns, and some
API design choices I would push back on. Let me go through them.

## 1. `write_meta` is not atomic

This was flagged in the design review and it is still not addressed in the
implementation. `helpers::write_meta` calls `std::fs::write` directly to the
final path:

```rust
std::fs::write(&paths.meta_file, content).map_err(|e| BenchError::Io {
    context: format!("writing metadata for bench \"{}\"", name),
    source: e,
})?;
```

If the process crashes or is killed during this write, the metadata file is
truncated or partially written. The next `read_meta` call will fail with a TOML
parse error, and the bench is effectively bricked until someone manually
reconstructs the file.

The fix is write-to-temp-then-rename:

```rust
let tmp = paths.meta_file.with_extension("toml.tmp");
std::fs::write(&tmp, &content)?;
std::fs::rename(&tmp, &paths.meta_file)?;
```

`rename` is atomic on POSIX. This is three lines. It should have been done from
the start. The `atomic_symlink` function in `fs.rs` already uses this exact
pattern for symlinks — apply the same discipline to metadata writes.

Similarly, `write_intent` in `intent.rs` creates the file and writes to it via
`File::create` + `write_all` + `sync_all`. The `sync_all` ensures durability
but does not ensure atomicity. If the process crashes between `create` (which
truncates) and `write_all`, you have an empty intent file. Use
write-to-temp-then-rename here too.

## 2. The `BenchError::Command` variant is a catch-all

The error enum is thoughtfully designed. Every lifecycle error variant includes
remediation in the Display message. Good. But `BenchError::Command` is used
for at least six distinct failure modes:

- Repo source path missing
- Source repo missing at merge time
- Merge rebase failure
- State filter parse error
- cp failure in reflink_copy
- Repo flag parse error

These are semantically different failures. Some are user input errors. Some are
filesystem state errors. Some are subprocess failures. Lumping them under a
single variant with `context: String, detail: String` means programmatic
consumers (via `--format json`) see `"kind": "Command"` for all of them. If you
ever want to distinguish "rebase conflict" from "source path missing" in a
script, you can't.

I would split this into at least:

```rust
#[error("{context}: source not found at {path}")]
SourceNotFound { context: String, path: PathBuf },

#[error("{context}: {detail}")]
SubprocessFailed { context: String, detail: String },

#[error("{detail}")]
InvalidInput { detail: String },
```

This preserves the structured error kind for JSON consumers without changing
the human-readable output.

## 3. `parse_repo_flag` returns `Result<_, String>`

```rust
pub fn parse_repo_flag(value: &str) -> Result<RepoFlag, String> {
```

This function is called from `create.rs` and the error is immediately wrapped:

```rust
parse_repo_flag(f).map_err(|detail| BenchError::Command {
    context: "parsing --repo flag".to_string(),
    detail,
})
```

The function should return `Result<RepoFlag, BenchError>` directly. Or, if you
want `types.rs` to remain free of error dependencies, define a `RepoParseError`
type in `types.rs` and have a `From<RepoParseError> for BenchError` impl. Using
`String` as an error type is a code smell that causes information loss and makes
the call site noisier.

## 4. `to_string_lossy` in path arguments

Several places pass paths to subprocess commands via `to_string_lossy()`:

```rust
// exec.rs
&["clone", "--bare", url, &dest.to_string_lossy()],
```

```rust
// sync.rs, merge.rs
&bench_repo_path.to_string_lossy(),
```

`to_string_lossy` replaces invalid UTF-8 bytes with the Unicode replacement
character. If a path contains non-UTF-8 bytes (which is legal on Linux), the
subprocess receives a corrupted path that does not exist.

For `Command::arg`, you should pass `OsStr` or `&Path` directly:

```rust
command.arg(dest)
```

`std::process::Command::arg` accepts `AsRef<OsStr>`, which `&Path` implements.
The current helper `run(cmd, args: &[&str], ...)` forces string conversion.
Consider changing the signature to accept `&[impl AsRef<OsStr>]`, or at minimum
use `OsString` instead of `&str` for path-valued arguments.

This is unlikely to matter in practice (bench names and common repo paths are
ASCII), but it is a correctness issue in the general case and the fix aligns
the code with Rust's path handling model.

## 5. `process_alive` casts `u32` to `i32`

```rust
fn process_alive(pid: u32) -> bool {
    nix::sys::signal::kill(
        nix::unistd::Pid::from_raw(pid as i32),
        None,
    )
    .is_ok()
}
```

`pid as i32` is a truncating cast. For PIDs > `i32::MAX` (2,147,483,647), this
wraps to a negative number. `Pid::from_raw` with a negative value is technically
sending signal 0 to a process group, not a process. On Linux, PIDs are
constrained to `i32::MAX` by default (`/proc/sys/kernel/pid_max`), so this is
unlikely to be a real problem, but the correct thing to do is:

```rust
let pid = i32::try_from(pid).ok()?;
```

or simply store the PID as `i32` in `IntentLog` since that is what the kernel
uses. The `std::process::id()` call returns `u32`, but on Linux the actual value
always fits in `i32`.

## 6. The `CommandOutput` trait

The trait design is clean:

```rust
pub trait CommandOutput {
    fn print(&self, format: &OutputFormat) { ... }
    fn print_human(&self);
    fn to_json(&self) -> serde_json::Value;
}
```

The default `print` method calls `serde_json::to_string_pretty(...).unwrap()`.
The `unwrap` is infallible here because `serde_json::Value` always serializes
successfully — but it reads like a potential panic to someone scanning the code.
Consider using `expect("serde_json::Value serialization is infallible")` to
document the invariant, or drop the unwrap entirely:

```rust
// This cannot fail: serde_json::Value always serializes.
println!("{}", serde_json::to_string_pretty(&self.to_json()).unwrap());
```

A more substantive issue: each command defines its own private output struct
(`AttachOutput`, `CreateOutput`, etc.). These are not visible to integration
tests. If you want to test the JSON output schema, you have to parse the stdout
of the binary. Consider making the output types public, or defining the JSON
schema centrally (e.g., as a set of `#[derive(Serialize)]` structs in
`types.rs`).

## 7. `is_url` is fragile

```rust
fn is_url(source: &str) -> bool {
    source.starts_with("http://")
        || source.starts_with("https://")
        || source.starts_with("git://")
        || source.starts_with("ssh://")
        || source.contains("@") && source.contains(":")
}
```

The last condition catches SCP-style URLs (`git@github.com:org/repo.git`). Due
to operator precedence, it evaluates as intended: `(... || ...) || (A && B)`.
But it reads ambiguously. Add explicit parentheses:

```rust
|| (source.contains('@') && source.contains(':'))
```

More importantly, a local path like `/home/user@work:/projects/repo` would
be misidentified as a URL. This is an edge case but a legitimate one — paths
with `@` and `:` exist. Consider matching specifically for the SCP pattern
(e.g., `user@host:path`, where there is no `/` before the `@`):

```rust
fn looks_like_scp_url(s: &str) -> bool {
    if let Some(at_pos) = s.find('@') {
        // SCP URLs have no slashes before the @
        !s[..at_pos].contains('/') && s[at_pos..].contains(':')
    } else {
        false
    }
}
```

## 8. Unused parameters

`_verbose` in `list::run` and `_workspace_flag` in `merge::run` are accepted
but ignored. This is fine as a "reserved for future use" pattern, but the
underscore prefix hides a missing feature. The `--verbose` flag is exposed to
users via clap, so they will pass it expecting it to do something. Either
implement it or remove it from the CLI definition. Accepting flags and silently
ignoring them is worse than not offering them.

## 9. Test isolation and `env::set_var`

```rust
// config.rs tests
fn test_expand_tilde() {
    std::env::set_var("HOME", "/home/testuser");
    // ...
}
```

`std::env::set_var` mutates global process state. If tests run in parallel
(which is the default for `cargo test`), this races with any other test that
reads `HOME`. In Rust 2024 edition, `set_var` is `unsafe` precisely for this
reason. Even on 2021 edition, it is a latent race.

The fix is either:
- Run these tests with `#[serial_test::serial]`
- Refactor `expand_tilde` to accept the home directory as a parameter
- Use a test-specific environment wrapper

The same issue applies to `test_resolve_config_env_overrides`, which sets and
removes `BENCH_ROOT` and `BENCH_MOUNT_DIR`.

## 10. Missing `#[must_use]` annotations

Several functions return values that callers should not silently discard:

- `FileLock::try_acquire` — dropping the lock immediately defeats its purpose
- `RollbackGuard::new` — dropping it immediately triggers rollback
- `check_stale_intent` — ignoring a `Some` result means skipping recovery

While Rust does warn on unused `Result` values, it does not warn on unused
non-`Result` returns. `#[must_use]` on `FileLock` and `RollbackGuard` would
catch accidental patterns like:

```rust
FileLock::try_acquire(&path)?;  // lock immediately dropped
```

This is a defensive annotation, not a current bug, but it costs nothing and
prevents a class of error.

## 11. `derive_repo_name` edge cases

```rust
pub fn derive_repo_name(source: &str) -> String {
    let path = source.trim_end_matches('/');
    let basename = path.rsplit('/').next().unwrap_or(path);
    basename.strip_suffix(".git").unwrap_or(basename).to_string()
}
```

Edge cases:
- `derive_repo_name(".git")` returns `""` — an empty string bench repo name
- `derive_repo_name("")` returns `""` — same
- `derive_repo_name("/")` returns `""` — after trimming, empty
- `derive_repo_name("///")` returns `""` — same

None of these are likely in practice, but the function should either validate
and return `Result`, or the caller should validate the derived name is
non-empty. Currently, an empty repo name would create a directory named "" which
is... not ideal.

## 12. Dependency choices

The dependency set is conservative and appropriate. A few notes:

- **`nix` 0.29 with `fs` and `signal` features**: Good. You use `Flock` and
  `kill`. This is the right crate for these operations.

- **`sha2` for cache key hashing**: SHA-256 is overkill for cache key
  derivation. You are hashing a URL to produce a directory name. A faster
  non-cryptographic hash (e.g., `xxhash` or even `std::hash`) would be
  sufficient and avoid the `sha2` dependency. But this is a minor concern —
  `sha2` is small and the hashing is a one-time cost per URL.

- **`chrono` for timestamps**: Fine. You use `DateTime<Utc>` and serde
  integration. The `time` crate is an alternative but chrono's serde support
  is more mature for TOML round-tripping.

- **No `anyhow`**: This is a deliberate choice and I respect it. The
  custom `BenchError` enum is more work but gives structured errors with
  per-variant exit codes and JSON output. This is the right tradeoff for a CLI
  tool that needs machine-readable error output.

## Summary

The implementation is solid for a first version. The error handling discipline
is genuinely good — every error variant includes remediation, the error kind
propagates to JSON, and the exit codes are structured. The module boundaries
are clean. The code reads well.

The critical fix is **atomic metadata writes** (item 1). This is a data
corruption vector that is trivial to close. Everything else is either an idiom
issue or a robustness improvement.

Prioritized list:

1. **Atomic write for `write_meta` and `write_intent`** — data corruption risk
2. **Fix `to_string_lossy` path handling** — correctness
3. **Split `BenchError::Command`** — API quality for JSON consumers
4. **Add parentheses in `is_url`** — readability
5. **Implement or remove `--verbose`** — user-facing correctness
6. **`#[must_use]` on guard types** — defensive annotation
7. **Replace `String` error in `parse_repo_flag`** — API hygiene
8. **Fix test isolation for `env::set_var`** — test correctness

The codebase is in good shape. These are refinements, not rewrites.
