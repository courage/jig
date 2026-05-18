# Expert Review: Testing Strategy for `bench` CLI

**Reviewer:** John Hughes, Chalmers University of Technology / QuviQ AB
**Date:** 2026-05-18
**Subject:** Property-based testing strategy for the `bench` microVM workstream manager (~4,000 LOC Rust)

---

## Preamble

I have been asked to review the testing strategy for `bench`, a CLI tool that
manages persistent directory trees ("benches") holding source repositories,
agent prompts, configuration, and artifacts, with the ability to attach these
benches to ephemeral microVMs via virtiofs. Having read the source code in
detail, I want to begin with a candid observation: this system is, at its core,
a *stateful filesystem manager with concurrent access and crash recovery
semantics*. That is precisely the class of system where property-based testing,
and state machine testing in particular, provides the greatest return on
investment. The current test suite, while competently written, does not exercise
the system's most critical correctness properties at all.

---

## 1. Assessment of the Current Test Suite

### 1.1 What the tests cover

The 38 existing tests fall into two categories:

**Unit tests for foundational modules** (26 tests across `types.rs`,
`config.rs`, `fs.rs`, `lock.rs`, `intent.rs`): These test parsing functions,
serialization roundtrips, filesystem primitives (`atomic_write_file`,
`atomic_symlink`, `RollbackGuard`, `clear_directory`), lock acquisition
semantics, and intent log write/read/clear. They are well-structured, use
`tempfile::TempDir` for isolation, and verify the contracts of their respective
modules in isolation.

**Integration tests** (12 tests in `tests/integration.rs`): These invoke the
compiled binary via `assert_cmd`, verifying error messages for invalid inputs
(`test_destroy_nonexistent`, `test_status_nonexistent`, `test_shelve_nonexistent`,
`test_create_missing_repo_flag`, `test_create_invalid_repo_spec`), empty-state
operations (`test_list_empty`, `test_doctor_clean`), JSON output formatting
(`test_list_json_empty`, `test_doctor_json`), and one structural detection
(`test_doctor_detects_orphaned_data`).

### 1.2 What the tests do *not* cover

The gap is stark. Of the 12 command modules that constitute the system's actual
behaviour -- `create`, `fork`, `destroy`, `list`, `status`, `attach`, `detach`,
`shelve`, `merge`, `sync`, `doctor`, `completions` -- totalling 1,847 lines of
command logic, **none** have unit tests for their `run()` functions. The
integration tests exercise only error paths and empty-state conditions; there is
not a single test that successfully creates a bench with a real (local)
repository, attaches it to a (mock) VM, detaches it, shelves it, forks it,
syncs it, merges it, or destroys it.

This means the following failure modes are entirely unexercised:

1. **State transition correctness.** Does creating a bench with state `Active`,
   shelving it (state becomes `Shelved`), then attaching a VM (which should
   re-activate it, per `attach.rs` line 65-69) actually produce the correct
   metadata state? Nobody knows.

2. **Invariant preservation across operations.** After any sequence of valid
   operations, do the metadata files in `meta/` correspond exactly to the data
   directories in `data/`? Do the symlinks in `mount_dir` point to valid bench
   data directories? The `doctor` command checks these invariants, but no test
   creates the conditions that would violate them.

3. **Crash recovery.** The intent logging system (`intent.rs`) and the
   `RollbackGuard` (`fs.rs`) are the project's primary defence against
   inconsistent state after a crash. Yet no test simulates a crash mid-operation
   and then verifies that `doctor --fix` or the stale intent recovery
   successfully restores consistency.

4. **Concurrency.** The lock hierarchy (global lock > per-bench lock > source
   repo lock, documented in `lock.rs`) is the project's primary defence against
   concurrent operation interference. Yet no test runs concurrent operations and
   verifies that locks are acquired in the correct order, that lock contention
   produces the expected `EXIT_LOCK` error code, or that concurrent reads
   (list, status, doctor) do not interfere with concurrent writes (create,
   attach, destroy).

5. **VM attachment lifecycle.** The attach/detach logic involves a subtle
   interplay: acquire global lock, acquire per-bench lock, check VM not already
   attached elsewhere, check bench not already attached to another VM, write
   intent log, stop VM, create symlink, clear ephemeral directory, start VM,
   clear intent. A failure at step 10 (VM start) triggers cleanup at
   `attach.rs` lines 130-133 (remove symlink, clear intent). No test verifies
   this rollback path.

6. **The `exec.rs` module.** The `TestVmManager` trait implementation exists
   (`exec.rs` lines 311-367) but is never used in any test. This is a test
   double without tests. The infrastructure for testability is present; the
   tests are not.

### 1.3 Verdict

The existing tests are necessary but radically insufficient. They verify that
the building blocks work; they do not verify that the building is sound. For a
system whose raison d'etre is managing stateful resources across crashes and
concurrent operations, this is a critical gap.

---

## 2. State Machine Testing

This is the area where I believe the greatest gains are to be had, and it is the
area I have spent the most time thinking about.

### 2.1 The bench lifecycle as a state machine

From my reading of the source code, each bench passes through the following
observable states, where state is the combination of metadata state, filesystem
presence, and VM attachment:

```
                         create
  (nonexistent) --------------------------> Active(detached)
                                                |
                            attach(vm)          |  shelve
                  +----------------------------+|+-----------> Shelved
                  |                             |               |
                  v               detach        |   attach(vm)  |
            Active(attached:vm) ----------> Active(detached) <--+
                  |                             |
                  |                             |  destroy
                  +------ [error: vm attached] -+-----------> (nonexistent)
                                                |
                                 fork           |
                                +---------------+
                                |
                                v
                          Active(detached)  [the new bench]
```

The key states are:

- **Nonexistent**: No meta file, no data directory.
- **Active, detached**: Meta file exists with `state: active`. Data directory
  exists. No symlink in `mount_dir` points to this bench.
- **Active, attached(vm)**: As above, plus a symlink `mount_dir/<vm>` points
  to `data/<bench>`. The VM service is (or should be) running.
- **Shelved**: Meta file exists with `state: shelved`. Data directory exists
  but ephemeral directory is empty. No VM attached.

### 2.2 Valid transitions

From the source code, the valid transitions are:

| From | Command | To | Preconditions |
|---|---|---|---|
| Nonexistent | `create(name, repos)` | Active(detached) | Name not already taken |
| Active(detached) | `attach(vm)` | Active(attached:vm) | VM not attached elsewhere; bench not already attached to a different VM |
| Active(attached:vm) | `detach` | Active(detached) | - |
| Active(detached) | `shelve` | Shelved | No VM attached |
| Shelved | `attach(vm)` | Active(attached:vm) | Implicitly re-activates (`attach.rs` line 65) |
| Active(detached) | `destroy` | Nonexistent | No VM attached; no unmerged workspaces (or `--force`) |
| Active(detached) | `fork(new_name)` | Active(detached) + Active(detached) [new] | New name not taken |
| Active(*) | `sync(repo, branch)` | Active(*) [repo updated] | Writable repo exists; source path exists |
| Active(*) | `merge(repo, branch)` | Active(*) [source updated] | Writable repo exists; source path exists |
| Any existing | `list` | Same | Read-only |
| Any existing | `status` | Same | Read-only |
| Any | `doctor` | Same (with optional repair) | Read-only unless `--fix` |

### 2.3 State machine model

In a property-based state machine test, we define:

1. A **model state** -- a simplified, in-memory representation of what we
   believe the system state should be.
2. A set of **commands** -- randomly generated operations.
3. **Preconditions** -- which commands are valid in the current model state.
4. **Postconditions** -- after executing a command against the real system,
   what should be true?
5. **State transitions** -- how does the model state change?

Here is the model I would propose:

```rust
/// The model state -- what we believe the system looks like.
struct Model {
    /// Map from bench name to its modelled state.
    benches: BTreeMap<String, BenchModel>,
    /// Map from VM name to the bench it is attached to (if any).
    vm_attachments: BTreeMap<String, String>,
}

struct BenchModel {
    state: BenchState,        // Active or Shelved
    repos: Vec<RepoSpec>,     // What repos were created with
    attached_vm: Option<String>,
}
```

The command type:

```rust
enum ModelCommand {
    Create { name: String, repos: Vec<RepoSpec> },
    Fork { existing: String, new_name: String },
    Destroy { name: String, force: bool },
    Attach { bench: String, vm: String },
    Detach { bench: String },
    Shelve { name: String },
    List,
    Status { name: String },
    Doctor { fix: bool },
}
```

Preconditions ensure we generate valid command sequences:

```rust
fn precondition(model: &Model, cmd: &ModelCommand) -> bool {
    match cmd {
        Create { name, .. } => !model.benches.contains_key(name),
        Fork { existing, new_name, .. } => {
            model.benches.contains_key(existing)
                && !model.benches.contains_key(new_name)
        }
        Destroy { name, .. } => {
            model.benches.get(name)
                .map(|b| b.attached_vm.is_none())
                .unwrap_or(false)
        }
        Attach { bench, vm } => {
            model.benches.contains_key(bench)
                && !model.vm_attachments.contains_key(vm)
                && model.benches[bench].attached_vm.is_none()
        }
        Detach { bench } => {
            model.benches.get(bench)
                .map(|b| b.attached_vm.is_some())
                .unwrap_or(false)
        }
        Shelve { name } => {
            model.benches.get(name)
                .map(|b| b.state == BenchState::Active && b.attached_vm.is_none())
                .unwrap_or(false)
        }
        List => true,
        Status { name } => model.benches.contains_key(name),
        Doctor { .. } => true,
    }
}
```

### 2.4 Invariants

After every command, the following invariants should hold:

**Inv1 -- Metadata/data consistency.** For every file `meta/<name>.toml`,
there exists a directory `data/<name>/`, and vice versa. This is exactly what
`doctor` checks (lines 98-141 of `doctor.rs`).

**Inv2 -- Symlink validity.** Every symlink in `mount_dir` points to a valid
`data/<bench>/` directory. No two symlinks point to the same bench. Every
symlink has a corresponding bench with `state == Active`.

**Inv3 -- VM attachment consistency.** If `mount_dir/<vm>` is a symlink to
`data/<bench>/`, then the model says bench `<bench>` is attached to VM `<vm>`,
and vice versa.

**Inv4 -- Shelved state implies detached.** If `meta/<name>.toml` contains
`state = "shelved"`, then no symlink in `mount_dir` points to `data/<name>/`.

**Inv5 -- Directory structure completeness.** For every existing bench, the
data directory contains the expected subdirectories: `repos/writable`,
`repos/readonly`, `artifacts`, `workspaces`, `ephemeral`. (This follows from
`BenchPaths::create_dirs()` in `types.rs` lines 92-99.)

**Inv6 -- Intent log cleanliness.** After a successful operation, no intent
file for the current PID should remain.

These invariants should be checked after *every single command* in the state
machine test. This is the power of the approach: rather than writing individual
tests for individual transitions, we verify global consistency properties across
arbitrary sequences of operations.

### 2.5 Modelling the interaction layers

The key insight is that we need to test at the right level of abstraction. I
would recommend testing the command `run()` functions directly, not via the CLI
binary. The reasons are:

1. **Speed.** Process spawning overhead dominates test execution time. State
   machine tests generate hundreds or thousands of command sequences; each
   sequence may contain tens of commands. If each command requires spawning a
   process, a single test run could take minutes.

2. **Controllability.** The `attach` and `detach` commands accept a `&dyn
   VmManager` (see `attach.rs` line 44 and `detach.rs` line 44). The
   `TestVmManager` already exists in `exec.rs`. By calling `run_with_vm_manager`
   directly, we can inject the test double and avoid any dependency on systemd.

3. **Observability.** By operating in-process, we can inspect filesystem state
   directly after each command, without parsing CLI output.

The testing architecture should therefore be:

```
+-------------------+     +------------------+     +------------------+
| State machine     | --> | Command run()    | --> | Filesystem       |
| (model + cmds)    |     | functions        |     | (tempdir)        |
+-------------------+     +------------------+     +------------------+
        |                         |                        |
        v                         v                        v
  Model state              TestVmManager             Invariant checks
  transitions              (mock VM ops)             (read fs state)
```

---

## 3. Concurrency and Crash Recovery Testing

### 3.1 Lock contention

The lock hierarchy documented in `lock.rs` (lines 1-9) specifies three levels:
global lock, per-bench lock, source repo lock. The current tests verify basic
lock semantics (exclusive vs. shared, contention detection) but do not test:

- That the lock ordering is actually respected by all commands. For instance,
  `attach.rs` acquires global then per-bench (lines 53, 61). `destroy.rs`
  acquires only per-bench (line 35). `shelve.rs` acquires global then per-bench
  (lines 35, 42). `merge.rs` acquires per-bench (shared) then source repo
  (lines 68, 79). A property-based test should verify that no sequence of
  concurrent commands leads to deadlock.

- That concurrent `list`/`status`/`doctor` (which skip locks entirely, per the
  comment in `lock.rs` line 9) can safely execute while a mutating command
  holds locks and is midway through a multi-step operation.

I would test concurrency by running pairs of operations in parallel threads
against the same `TempDir` root:

```rust
fn concurrent_pair_property(tc: TestCase) {
    let root = TempDir::new().unwrap();
    // ... set up initial state ...

    let cmd_a = tc.draw(command_generator(&model));
    let cmd_b = tc.draw(command_generator(&model));

    let (result_a, result_b) = thread::scope(|s| {
        let a = s.spawn(|| execute(cmd_a, &config));
        let b = s.spawn(|| execute(cmd_b, &config));
        (a.join().unwrap(), b.join().unwrap())
    });

    // At least one must succeed, or both fail with LockContention
    // The system must be in a consistent state afterwards
    check_invariants(&config);
}
```

The key property here is not linearizability in the database sense (we are not
testing a concurrent data structure) but rather **mutual exclusion correctness**:
concurrent mutating operations must either serialise via locks or fail with
`LockContention`, and no combination of outcomes may leave the system in an
inconsistent state.

### 3.2 Crash recovery via intent log replay

The intent logging design in `intent.rs` follows a classic write-ahead pattern:
write intent before the operation, clear it after success. The recovery logic in
`recover()` (lines 124-187) handles each operation type differently:

- Interrupted `Create`: remove partial data dir and meta file.
- Interrupted `Destroy`: finish removing data dir and meta file.
- Interrupted `Attach(SymlinkUpdated)`: remove stale symlink.
- Interrupted `Attach(VmStarted)`: stop VM, remove symlink.
- Interrupted `Detach(VmStopped)`: remove stale symlink.

The critical question is: *for every point at which an operation could be
interrupted, does the recovery logic restore the system to a consistent state?*

To test this, I would use a technique I have applied successfully at QuviQ: **fault
injection at filesystem operations**. The idea is to wrap the filesystem layer
so that operations can be made to fail at controllable points.

For this project, the most practical approach is simpler: since each command's
`run()` function performs a known sequence of side effects, we can:

1. Execute the command partially (by injecting a failure at a specific step).
2. Write the appropriate intent file to simulate the incomplete operation.
3. Run `doctor --fix` (or the `recover()` function directly).
4. Verify that the system is back in a consistent state.

The property is:

> For any operation O, and any point P at which O could be interrupted, if the
> intent log for O exists and the filesystem is in the state it would be at
> point P, then `recover()` followed by an invariant check succeeds.

With property-based testing, we can generate the *operation* and the
*interruption point* randomly, achieving coverage that would be impractical
with hand-written tests.

### 3.3 Partial failure scenarios

The `RollbackGuard` in `fs.rs` (lines 133-156) is designed to clean up on panic
or early return. A subtlety: the guard only removes the *data directory*, not
the *metadata file*. If `create.rs` fails between writing metadata (line 188)
and disarming the guard (line 191), the guard will remove the data directory but
leave an orphaned metadata file. Inspection of the code shows that metadata is
written *before* the guard is disarmed (line 188 vs. 191), so this window exists.

The `doctor` command should detect this case (orphaned meta without data,
`doctor.rs` lines 124-141), but no test verifies it.

### 3.4 Race conditions in filesystem operations

The `atomic_write_file` and `atomic_symlink` functions in `fs.rs` use a temp
file with the process ID in its name (`format!(".{}.{}.tmp", filename,
std::process::id())`). This means two processes with different PIDs can safely
write concurrently, but two threads *within the same process* would use the
same temp file. This is not a problem in production (one CLI invocation per
process), but it is a concern for in-process concurrent tests. The test
infrastructure must account for this, either by ensuring filesystem operations
are not truly concurrent within a single process, or by monkey-patching the
temp file naming.

---

## 4. Specific Properties for This System

### 4.1 Create-destroy roundtrip

> For any valid bench name and repo specification, `create(name, repos)`
> followed by `destroy(name, force=true)` leaves the filesystem identical to
> its initial state (no files or directories created under `root` that were not
> there before, modulo lock files and cache directories).

This is the simplest property and should be the first one implemented. It
verifies that the system does not leak resources.

### 4.2 Attach-detach idempotence

> For any bench in Active(detached) state and any VM name, `attach(bench, vm)`
> followed by `detach(bench)` returns the bench to Active(detached) state with
> no symlink in `mount_dir` and the ephemeral directory cleared.

Note the subtlety: `attach` clears the ephemeral directory (`attach.rs` line
126), so the bench after detach is not *identical* to the bench before attach.
The property must account for this.

### 4.3 Arbitrary valid sequences preserve consistency

> For any sequence of commands where each command satisfies its precondition
> with respect to the model, the system invariants (Inv1 through Inv6 from
> Section 2.4) hold after every command.

This is the master property. It subsumes all the individual roundtrip
properties. In my experience, this single property, tested with a state machine
model, finds more bugs than dozens of hand-written scenario tests.

### 4.4 Doctor detects all inconsistencies

> For any filesystem state that violates one or more of the invariants,
> `doctor` (without `--fix`) reports at least one issue.

This is a *metamorphic* property: we deliberately corrupt the state (delete a
meta file, create an orphaned data dir, create a dangling symlink, leave a
stale intent file) and verify that doctor detects it.

> For any filesystem state that violates one or more of the invariants,
> `doctor --fix` restores all invariants.

This is the stronger variant. It is particularly important because doctor is the
user's last line of defence.

### 4.5 Fork creates an independent copy

> After `fork(existing, new_name)`, the new bench has the same repos as the
> original but operations on one do not affect the other.

This can be tested by forking, then modifying the original (e.g., shelving it),
and verifying the fork is unaffected.

### 4.6 Shelve clears ephemeral data

> After `shelve(name)`, the bench's ephemeral directory is empty, and the
> metadata state is `Shelved`.

### 4.7 Negative properties

These are also important:

> `destroy` on a bench with an attached VM fails with `VmAttached` error.
> `shelve` on an already-shelved bench fails with an appropriate error.
> `attach` when the VM is already attached elsewhere fails with `VmAlreadyAttached`.
> `create` with a duplicate name fails with `BenchExists`.

These are the *negative precondition* tests. In a state machine model, we can
also generate commands that violate preconditions and verify they produce the
expected errors without corrupting state. This is extremely valuable: it tests
not just the happy path but the error handling paths that protect invariants.

---

## 5. Shrinking and Counterexample Quality

### 5.1 Why shrinking matters for stateful tests

When a state machine test finds a failing command sequence, it might look like:

```
Create("bench-a", [repo1])
Create("bench-b", [repo2])
Attach("bench-a", "vm-1")
List
Detach("bench-a")
Fork("bench-a", "bench-c")
Attach("bench-c", "vm-2")
Shelve("bench-a")
Attach("bench-a", "vm-1")    // <-- invariant violation detected here
```

Without shrinking, the developer must read through all 9 steps and determine
which are relevant. With shrinking, the framework will automatically try to
remove unnecessary commands and simplify the arguments, potentially producing:

```
Create("a", [repo1])
Shelve("a")
Attach("a", "vm")            // <-- same violation, 3 steps instead of 9
```

In my experience with Erlang QuickCheck and QuviQ's commercial tool, shrinking
routinely reduces counterexamples from 30-50 steps to 3-7 steps. The ratio of
debugging time with vs. without shrinking is often 10:1 or worse.

### 5.2 What makes a good minimal counterexample

A good minimal counterexample for a state machine test has four qualities:

1. **Minimal length.** No command can be removed without the property passing.
2. **Minimal arguments.** Bench names are short ("a", "b"), repo specs are
   simple, VM names are short.
3. **Causal clarity.** The sequence reads as a clear narrative: "create a
   bench, do X to it, and the invariant breaks."
4. **Reproducibility.** The same seed produces the same counterexample, and
   re-running with the counterexample as a regression test is trivial.

Hegel's draw-based API should support integrated shrinking (where the draws are
shrunk holistically rather than independently). This is important because
shrinking a command sequence often requires shrinking the arguments in tandem --
for example, replacing a bench name in a `Create` command requires replacing
the same bench name in all subsequent commands that reference it.

### 5.3 A note on hegel-rust

Having reviewed the hegel-rust framework, I observe that it provides generators,
a draw-based API (`tc.draw(generator)`), and automatic shrinking. It does not,
as of this writing, appear to provide built-in state machine testing
infrastructure (unlike Erlang QuickCheck's `eqc_statem` or Hypothesis's
`RuleBasedStateMachine`). This means you will need to build the state machine
testing layer yourself on top of hegel's primitives.

This is entirely feasible. The draw-based API is well-suited to it. The
approach is:

```rust
#[hegel::test]
fn bench_state_machine(tc: TestCase) {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let config = Config { root: root.path().to_owned(), mount_dir: mount.path().to_owned() };
    let vm_mgr = TestVmManager::new();
    let mut model = Model::new();

    // Draw a sequence length, then draw that many commands
    let num_steps = tc.draw(gs::integers_in_range(1..=20));
    for _ in 0..num_steps {
        let cmd = tc.draw(command_generator(&model));

        // Execute against real system
        let result = execute_command(&cmd, &config, &vm_mgr);

        // Update model
        model.apply(&cmd, &result);

        // Check invariants
        check_invariants(&config, &model);
    }
}
```

The `command_generator` function must inspect the current model state to
generate only valid commands (or a mix of valid and invalid commands, depending
on what we want to test). This is where the draw-based API excels: each draw
can depend on the results of previous draws.

---

## 6. Practical Recommendations

### 6.1 Phased adoption plan

I recommend the following phases, ordered by impact-to-effort ratio:

**Phase 1: Test harness and simple properties (1-2 days)**

Build the test infrastructure:

- A `TestHarness` struct that creates a `TempDir` for root and mount_dir,
  initialises a `Config`, and provides a `TestVmManager`.
- Helper functions to create benches with local repos (you will need a small
  fixture: a git repository in a tempdir that can be used as a `--repo` source).
  Use `git init && git commit --allow-empty -m init` to create minimal repos.
- The invariant checking functions from Section 2.4.

Then write simple non-PBT tests for the happy paths: create a bench, verify
invariants, destroy it, verify invariants. Attach, verify, detach, verify.
This fills the most critical gap in the current suite.

**Phase 2: State machine model (2-3 days)**

Implement the state machine model from Section 2.3:

- The `Model` struct and its transitions.
- The `command_generator` that generates valid commands given the current model.
- The `execute_command` function that dispatches to the real `run()` functions.
- The postcondition checks.

Start with just `Create`, `Destroy`, `List`, and `Doctor`. Verify Inv1-Inv6
after each step. Run with 100 command sequences of length 1-10.

**Phase 3: Full lifecycle (1-2 days)**

Add `Attach`, `Detach`, `Shelve`, `Fork` to the state machine. This is where
the model becomes genuinely interesting, because the interaction between
attachment state and bench state creates the combinatorial explosion that hand-
written tests cannot cover.

**Phase 4: Crash recovery testing (2-3 days)**

Implement the fault injection approach from Section 3.2. For each command,
identify the side-effect steps and create a way to simulate interruption at
each step. Verify that `recover()` + invariant check succeeds.

**Phase 5: Concurrency testing (1-2 days)**

Implement the concurrent pair testing from Section 3.1. Generate pairs of
commands, execute them in parallel threads, verify invariants.

**Phase 6: Merge/sync testing (2-3 days)**

Add `Merge` and `Sync` to the state machine. This requires richer git fixture
setup (repos with actual commits) but tests the most complex command logic.

### 6.2 Practical considerations for the test infrastructure

**Avoiding git clone overhead.** The `create` command clones repos, which is
slow even for local repos. For state machine tests that create and destroy
many benches, I recommend:

- Creating a single small fixture repo at the start of each test (one commit,
  one file).
- Reusing it across all `Create` commands in the sequence.
- Using `git init --bare` + `git commit-tree` for maximum speed.

**The `TestVmManager` is essential.** Use it for all state machine tests. The
real systemd integration should be tested separately (if at all) in a dedicated
integration test that runs on a system with microVM support.

**Filesystem assertions.** Write a function `fn filesystem_snapshot(root:
&Path) -> BTreeMap<PathBuf, FileType>` that recursively walks the root and
records every file, directory, and symlink. Use this for before/after
comparisons in roundtrip properties.

**Separating concerns.** I would suggest organising the property tests in a
file structure such as:

```
tests/
  property/
    mod.rs          -- test harness, helpers, invariant checks
    model.rs        -- Model struct, transitions, preconditions
    generators.rs   -- command generators using hegel
    lifecycle.rs    -- state machine property tests
    crash.rs        -- crash recovery property tests
    concurrent.rs   -- concurrency property tests
```

### 6.3 What to test first

If I had to choose a single test to write today, it would be:

> Generate a random sequence of Create, Attach, Detach, Shelve, Destroy
> commands, respecting preconditions. After each command, verify that the set of
> meta files matches the set of data directories, and that symlinks in
> mount_dir point to valid bench data directories.

This single test, with 100 random sequences of length 10-20, would exercise
more of the codebase than the entire existing test suite combined. It would
likely find bugs. It would certainly find them when the codebase changes.

### 6.4 On the choice of hegel-rust

Hegel is a reasonable choice for the generator and shrinking infrastructure.
Its draw-based API is well-suited to the kind of dependent generation that
state machine tests require (where the set of valid commands depends on the
current model state). The main gap is the lack of built-in state machine
abstractions, but as I outlined in Section 5.3, these can be built
straightforwardly on top of the draw API.

If you find yourself wanting richer state machine infrastructure, the
`proptest` crate with its `proptest-state-machine` extension is an alternative
worth evaluating. However, hegel's integrated shrinking approach (inherited from
Hypothesis) has theoretical advantages over proptest's type-directed shrinking
for stateful tests, because it can shrink the *choices* rather than the
*generated values*, which tends to produce better minimal counterexamples for
command sequences.

---

## 7. Summary

The bench CLI has a well-designed architecture for correctness: atomic
filesystem operations, intent logging, lock hierarchies, rollback guards. But
these mechanisms are tested only in isolation, never in composition. The system
is a textbook candidate for state machine testing: it has a clear state space,
well-defined transitions, observable invariants, and interesting failure modes
(concurrency, crash recovery). The current test suite provides no confidence
that the system handles any of these correctly.

Property-based testing, and state machine testing in particular, can close this
gap efficiently. The existing `TestVmManager` and the command functions' clean
separation of concerns (accepting `&Config`, `&dyn VmManager`, working on
filesystem state) make the system unusually well-suited to this approach. The
investment of approximately two weeks of focused effort would yield a test suite
that provides genuine confidence in the system's correctness properties -- not
just "does the happy path work?" but "does any valid sequence of operations
leave the system in a consistent state?" The latter is the question that
matters for a tool managing persistent state across crashes and concurrent
operations.

---

*John Hughes*
*Chalmers University of Technology / QuviQ AB*
