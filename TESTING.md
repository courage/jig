# Testing jig

This document describes how testing works in `jig` and how to contribute tests.
It is normative: it describes the test suite as it actually is. When the code and
this document disagree, the code wins — update this document to match.

## Running the tests

`cargo` is not on `PATH`; run it through the Nix dev shell:

```bash
nix develop --command cargo test
```

### The `nix build` gate

```bash
nix build        # clippy -D warnings + the full test suite, sandboxed
```

`nix build` is the mandatory gate before committing. It does two things `cargo test`
does not:

1. Runs `clippy` with `-D warnings` as a build input — any lint fails the build.
2. Runs the entire test suite inside the Nix sandbox, which has **no `$HOME`, no
   network, no systemd, and no global git or jj config.** A test that passes under
   `cargo test` in the dev shell but leans on the host environment will fail here.

`jujutsu` (jj) and `git` are provided to the sandbox via
`nativeCheckInputs = [ git jujutsu ]` in `nix/package.nix`, so the jj-dependent tests
run inside the sandbox too.

New source files are invisible to `nix build` until tracked. After creating a file,
run `jj file track <path>` before building.

## Test architecture — the layers

Tests are organised by layer, from cheapest/most isolated to most end-to-end. Each
layer has a distinct purpose; place a new test in the lowest layer that can verify
the behaviour.

### 1. Pure unit tests

Plain `#[cfg(test)]` modules next to the code, for parsing, config resolution, and
path construction — logic with no filesystem or subprocess dependency.

Locations: `src/types.rs` (repo-spec parsing, `derive_repo_name`), `src/config.rs`
(config precedence, tilde expansion), `src/error.rs`, `src/intent.rs`,
`src/completions.rs`, and others.

Example: `src/config.rs` tests `resolve_config_with_env` against an injected
`ConfigEnv` to prove flags beat env vars beat defaults, without touching the
process environment.

### 2. Property tests (proptest) — `tests/property.rs`

For properties that must hold across *all* inputs: roundtrips, parser totality, and
invariants. proptest finds counterexamples and shrinks them to a minimal failing
case.

What lives here:

- **Roundtrips** ("there and back again"): `parse_repo_flag` parse/format,
  `JigMeta` and `IntentLog` TOML serialize/deserialize.
- **Parser/invariant properties**: `derive_repo_name` is never empty, never ends in
  `.git`, and is never `.` or `..` (so joining it onto a parent always produces a
  child, never a path escape); config flags always win.

**Rule — seed known edge cases.** Pure random generation misses specific values like
`"."`, `".."`, and `""`. When a property is edge-case-sensitive, seed those values
explicitly with `prop_oneof!` alongside the random generator. See
`derive_repo_name_is_valid_dir_component`, which lists `.`, `..`, `./`, `../`, `/`,
`.git`, `""`, etc. before falling through to `".*"`.

### 3. Filesystem / module tests with `TempDir`

`#[cfg(test)]` modules that need real files use `tempfile::TempDir` for an isolated,
auto-cleaned directory. Examples: `src/fs.rs` (atomic write, atomic symlink, rollback
guards), `src/lock.rs` (lock contention), `src/intent.rs` (intent log read/write),
`src/commands/doctor.rs`. These never write outside their `TempDir`.

### 4. The adversarial lifecycle model — `src/lifecycle_tests.rs`

A Hughes-style state-machine test (gated `#[cfg(test)] mod lifecycle_tests;`, so it
runs under `--lib`). A `Model` tracks the expected set of jigs and VM→jig
attachments; proptest generates a sequence of abstract `Op`s applied to both the
model and the real system:

- **Legal** ops are applied to the system and the model, then the on-disk invariants
  are asserted.
- **Illegal** ops (precondition violations — attach an already-attached VM, attach a
  second VM to a busy jig, destroy a jig with a VM attached, double-create, fork onto
  an existing name, operate on a missing jig, detach a jig with no VM) are issued
  against the real system and asserted to be **rejected with the exact `JigError`
  variant** (`assert_rejected` matches the concrete variant, so a behaviour change
  fails loudly). An illegal op must leave on-disk state unchanged.

Five on-disk invariants are checked in `check_invariants` after **every** step:

1. metadata ↔ data consistency (every model jig has a meta file and a data dir);
2. no orphaned meta or data (every meta/data on disk maps to a model jig);
3. symlink validity (every model attachment is a correct symlink, and no symlink
   exists for an unmodeled VM);
4. directory-structure completeness (`repos/writable`, `repos/readonly`, `artifacts`,
   `workspaces` exist for each jig);
5. no stale intent logs.

The model is **single-threaded**: with one global lock (see below) there is no
interleaving to model, so this matches the real concurrency model rather than
implying a richer one. The runner is `proptest!`, so a failing op sequence shrinks to
a minimal counterexample. Alongside the model are a few standalone property-style
tests (`create_destroy_leaves_no_trace`, `attach_detach_roundtrip`,
`fork_independence`, `doctor_detects_all_corruption_types`).

### 5. CLI end-to-end — `tests/integration.rs`

Exercises the built binary through its real argument parsing, output formatting, and
exit codes via `assert_cmd`. `jig_cmd(root, mount_dir)` builds a command pinned to a
`TempDir` root and mount dir. Covers create/list/status/destroy/fork/sync/merge,
doctor, dynamic shell completion, and error paths. `create_fixture_repo` builds a
minimal plain-git source repo for `--repo`.

### 6. The fake VMM harness

attach/detach/status are the only commands that drive a VM manager, which on a real
host is systemd — unavailable in the sandbox. The `FakeVmm` struct writes a pure
`/bin/sh` script (depending only on coreutils) and a `config.toml` `[vmm]` table
pointing `start`/`stop`/`status` at it; `jig_cmd_vmm` wires `jig` to it via
`XDG_CONFIG_HOME`. The script records running VMs as files under a state dir and
appends every invocation to a log, so tests can assert real ordering (e.g. attach
stops before it starts) and real running/stopped state. This stands in for systemd,
virtiofs, and real VMs.

### 7. The `JIG_FAULT_INJECT` crash harness — `src/fault.rs`

`fault::maybe_abort(label)` calls `std::process::abort()` (SIGABRT) when the
`JIG_FAULT_INJECT` env var equals `label`. It is compiled into release builds (no
cargo feature gate) so the binary under test is the binary shipped; the cost when the
var is unset is a single env lookup. This lets a test crash the real process at a
precise point, leaving genuine partial on-disk state, then run another `jig` command
to trigger startup intent recovery and assert recovery actually happened — proving
crash recovery for real, not in simulation.

Labels in use (see `src/fault.rs` and the call sites):

- `after_symlink` — attach: after the mount symlink is created, before VM start
  (`src/commands/attach.rs`).
- `after_vm_start` — attach: after `vm_mgr.start()` returns Ok, before the intent is
  cleared (`src/commands/attach.rs`).
- `after_data_removed` — destroy: after the data dir is removed, before the meta file
  is removed / intent cleared (`src/commands/destroy.rs`).
- `mid_create` — create: after the data directory tree is created, before repos are
  cloned (`src/commands/create.rs`).

The crash tests in `tests/integration.rs` assert:

- `test_crash_after_vm_start_recovery_stops_vm`: attach aborts at `after_vm_start`
  (asserting SIGABRT / exit 134), leaving a symlink, a "running" fake VM, and an
  intent. A subsequent `jig` invocation (no fault var) must remove the symlink **and
  stop the VM** (verified through the fake VMM's state file and stop log), and run a
  `stop` for that VM. The stop assertion is load-bearing: it distinguishes correct
  `VmStarted`-phase recovery from merely removing the symlink.
- `test_crash_after_data_removed_recovery_finishes_destroy`: destroy aborts at
  `after_data_removed`, leaving the data gone but the meta present. Recovery must
  finish the destroy (meta removed, no data, no stale intent), and `doctor` must then
  report a clean system.

### 8. The jj-colocated fixture — `create_jj_fixture_repo`

Every plain-git fixture causes `jj git export`/`import` to short-circuit to
`Ok(false)` (no `.jj` dir), so jj-dependent behaviour would go untested.
`create_jj_fixture_repo` builds a real colocated repo (`jj git init --colocate` on a
git repo with one commit) — exactly what `jig create` produces. It drives the
jj-specific paths: merge's `jj git export` → git ref → fast-forward and its
anonymous-work warning; destroy's unmerged-work check against real bookmarks; and
`status` / `list --verbose` progress against a real workspace with a known number of
commits.

Destroy's check on a colocated repo is jj-native, not git-only: it lists committed
work via the revset
`::visible_heads() ~ ::remote_bookmarks(remote=exact:"<source>") ~ empty()` so it sees
commits the agent never put on a bookmark. The revset is deliberately
config-independent (`::visible_heads()`, not `mutable()`), so a host `immutable_heads()`
cannot shrink this irreversible gate. The dedicated cases are:

- `test_jj_destroy_blocked_by_unmerged_bookmark` — work on a bookmark off `main`.
- `test_jj_destroy_blocked_by_unbookmarked_commit` — **committed but unbookmarked**
  work (no git ref exists for it); the git-only check would miss this and silently
  destroy it, so this is the load-bearing regression for that data-loss path.
- `test_jj_destroy_blocked_despite_hostile_immutable_heads` — host config sets
  `immutable_heads() = all()`; destroy must still block (proves the gate does not
  depend on `mutable()`). With a `mutable()`-based revset this destroy would have
  succeeded and deleted the work.
- `test_jj_destroy_allowed_after_merge` — once merged, the check finds nothing.
- `test_jj_destroy_blocked_when_export_fails` — `.jj/repo` corrupted so `jj git
  export` errors; destroy cannot verify jj state and is blocked.

These tests run config-sensitive revsets, so they invoke destroy through
`jig_cmd_jj_isolated`.

### 9. The `JIG_JJ_BIN` no-jj seam — `src/exec.rs`

Every jj invocation resolves its program name through `exec::jj::jj_bin()`, which
honours the `JIG_JJ_BIN` env var (default `"jj"`). Tests set
`JIG_JJ_BIN=/nonexistent/jig-test-jj` (`jig_cmd_no_jj`) so every spawn fails with a
real `io::ErrorKind::NotFound` — exactly what a host with no jj produces. This is
used rather than PATH filtering because jj and git share a profile bin dir in the
sandbox, so filtering PATH would also hide git. The no-jj tests assert create, status,
list --verbose, sync, fast-forward merge, and destroy all succeed on plain-git repos
with no jj-related error, and that `--verbose` progress degrades to `null`.

One deliberate exception: destroy on a **colocated** repo (a `.jj/` directory exists,
detectable without the binary) when jj is unavailable is *blocked*, not allowed —
`test_jj_destroy_blocked_on_jjless_host_when_colocated`. The host cannot verify jj
state, and the git-only view may look clean while unbookmarked or uncommitted jj work
is present, so destroy refuses without `--force` rather than risk silent data loss.
This is distinct from the plain-git no-jj case (no `.jj/`), which still succeeds.

## Hermeticity rules and why

The Nix sandbox has no `$HOME`, no network, no systemd, and no global git or jj
config. Tests must not depend on any of those, so they behave identically in the dev
shell and under `nix build`. Concretely:

- **No process-environment mutation for config.** Resolve config through the injected
  `ConfigEnv` (`config::resolve_config_with_env`) instead of reading/setting env vars,
  so tests are deterministic and parallel-safe.
- **Git identity via `-c` flags.** A sandboxed git has no `user.name`/`user.email`.
  Commits in fixtures pass `-c user.email=… -c user.name=…` (or set them in local repo
  config), never relying on a global gitconfig.
- **Isolated jj config.** jj layers config from `$HOME`/`$XDG_CONFIG_HOME` *and*
  `$JJ_CONFIG`; setting `JJ_CONFIG` alone is not enough, because a host user config
  (e.g. one defining `trunk()`/`immutable_heads()` as `main@origin`) would still be
  read and break commands in a repo with no `origin`. The jj helpers point `HOME` and
  `XDG_CONFIG_HOME` at empty temp dirs *and* supply identity via `JJ_CONFIG`, so jj
  sees only the test's config (`jj()` and `jig_cmd_jj_isolated` in
  `tests/integration.rs`).
- **No systemd.** attach/detach/status go through the `/bin/sh` fake VMM, never real
  systemd.
- **Assert subprocesses succeeded.** Fixture helpers assert `status.success()` rather
  than silently ignoring failures.

New tests must follow these rules. A test that needs a git identity uses `-c` flags; a
test that touches jj uses the isolated-config helpers; a test that needs a VM uses the
fake VMM; a test that resolves config injects a `ConfigEnv`.

## What is verified

- **Lifecycle invariants**: the five on-disk invariants hold after every legal and
  illegal step (lifecycle model).
- **Illegal-move rejection**: precondition violations are rejected with the exact
  `JigError` variant and change no state.
- **Locking contention**: a held global lock makes a mutating command fail fast with
  `LockContention` (exit code 2) and change no state (`src/lock.rs`). The model is a
  single global lock — there is no lock hierarchy.
- **Merge**: fast-forward advances the source ref; a jig whose work the source
  already contains (re-merge, or the source moved on past it) reports "already up
  to date" rather than divergence and moves nothing, with real and dry-run output
  agreeing (`test_merge_already_merged_reports_up_to_date`); genuine divergence
  (a distinct commit on each side) is rejected non-zero with a hint naming both
  repo paths and leaving the source unchanged; `--dry-run` previews every case
  and modifies nothing (merge is fast-forward-only).
  Committed work on no bookmark yields an advisory `warning` (merge stays a no-op
  and still succeeds), which clears once the work is bookmarked
  (`test_jj_merge_warns_about_unbookmarked_work`). An ordinary mid-edit working
  copy must NOT warn — the revset excludes `working_copies()`
  (`test_jj_merge_no_warning_for_mid_edit_working_copy`).
- **Crash recovery**: the `JIG_FAULT_INJECT` tests prove attach and destroy recover
  correctly after a real mid-operation abort (including stopping an orphaned VM).
- **jj progress + degradation**: exact workspace/revision/changed-file/insertion/
  deletion counts on a known colocated state; clean degradation to `null` on a
  non-colocated repo.
- **jj-optional behaviour**: every command works correctly with jj absent
  (`JIG_JJ_BIN` seam) on plain-git repos; the one exception is destroy on a colocated
  repo with jj absent, which is conservatively blocked (jj state unverifiable).
- **Destroy never silently drops committed jj work**: the unmerged-work check is
  jj-native on colocated repos, so committed-but-unbookmarked commits block destroy
  (overridable by `--force`).
- **Config precedence**: flags beat env beats defaults; tilde expansion.
- **Repo-spec parsing safety**: `parse_repo_flag` roundtrips and rejects bad specs;
  `derive_repo_name` never yields a path-escaping component.

## What is intentionally NOT tested, and why

These are deliberate boundaries, not gaps:

- **Power-loss / fsync durability.** Whether a write survives a kernel-level power
  loss cannot be exercised by a unit or integration test. Crash *recovery* is tested
  for real via the fault hook; physical durability rests on the obvious correctness of
  the atomic-write / intent-log / rollback machinery.
- **Real btrfs reflink fast path.** `fs::reflink_copy` first tries `cp
  --reflink=always`; on a filesystem without reflink support (the CI/sandbox fs) that
  fails and it falls back to `cp --reflink=auto` (a full copy). Only the full-copy
  fallback runs in the suite; the reflink fast path requires a btrfs filesystem that
  CI does not provide.
- **Real systemd / virtiofs / real VMs.** The fake VMM stands in for the VM manager;
  the suite never boots a VM or mounts virtiofs.
- **Concurrent multi-process races.** Operations serialize on a single global
  exclusive lock and concurrent `jig` invocations are not a goal — a contender fails
  fast with `LockContention`. There is no ordering to race, so concurrent
  interleavings are not modeled.

## How to add a test

1. **Choose the lowest layer that can verify the behaviour.** Pure logic → a unit
   test next to the code. An invariant over all inputs → a property test. Logic
   needing real files → a `TempDir` module test. Command behaviour → a command-level
   call (as in the lifecycle model) or, when argument parsing / exit codes / output
   formatting matter, a CLI end-to-end test in `tests/integration.rs`.

2. **Property vs. example.** Write a property test when a rule must hold for *all*
   inputs (roundtrip, totality, an invariant). Write an example test for a specific
   input, a boundary, or a documented edge case. For edge-case-sensitive properties,
   seed the known problem inputs with `prop_oneof!` alongside random generation.

3. **Command-level vs. CLI-level.** Test command logic by calling
   `commands::<cmd>::run(...)` directly (fast, structured errors to assert on, as the
   lifecycle model does). Reserve `tests/integration.rs` for behaviour that only the
   real binary exhibits: parsing, exit codes, human/JSON output.

4. **Assert on structured JSON, not strings.** When a command supports
   `--format json`, parse the output (`serde_json::from_slice`) and assert on the
   structure, not substrings. String-matching JSON is brittle; the JSON schema is part
   of the contract.

5. **Adding lifecycle behaviour.** When you add a command or state transition that the
   model should cover, extend `src/lifecycle_tests.rs`: add the `Op`, apply it to the
   `Model`, and — if it introduces a new on-disk guarantee — encode that guarantee as a
   new invariant in `check_invariants` so it is checked after every step. New illegal
   moves get a matching `ExpectedErr` and a concrete `JigError` variant to assert.

6. **Stay hermetic.** Follow the hermeticity rules above for any new test.

7. **Gate before committing.** Run `nix build` (and `jj file track` any new file)
   before treating the change as done.
