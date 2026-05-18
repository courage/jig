# Testing Strategy Review: bench CLI

**Reviewer:** David MacIver
**Date:** 2026-05-18
**Project:** bench -- CLI for managing microVM workstream benches (~4,000 LOC Rust)
**Scope:** Full test suite assessment, property-based testing applicability, hegel-rust evaluation

---

## 1. Assessment of the Current Test Suite

### What you have

38 tests across 6 locations. Let me be specific about what each group is
actually testing.

**`src/types.rs` (9 tests):** These are the best tests in the project. The
`parse_repo_flag` tests cover the important cases -- local paths, URLs with
colons (the `https://example.com:8080` case is exactly the kind of thing that
catches real bugs), explicit names, and a couple of error cases. The
`derive_repo_name` tests cover the three main branches. The serialization
roundtrip test verifies that `BenchMeta` survives a TOML encode/decode cycle.
The `BenchPaths` construction test is a bit trivial but fine.

**`src/config.rs` (3 tests):** Good use of the `ConfigEnv` struct to make
config resolution testable without touching process-global environment
variables. The three tests cover the precedence chain: flags > env > defaults.
Missing: there is no test for tilde expansion on the bare path `"~"` combined
with `None` for home. That is tested for `"~/benches"` but the `path == "~"`
branch only appears in the `test_expand_tilde` test.

**`src/fs.rs` (6 tests):** These are solid operational tests. `atomic_write_file`
is tested for both creation and overwrite, plus stale-temp-file cleanup.
`atomic_symlink` is tested for creation and replacement. `RollbackGuard` is
tested both armed and disarmed. `clear_directory` is tested with nested
contents.

**`src/intent.rs` (5 tests):** Good coverage of the write/read/clear lifecycle.
The stale-PID detection test uses PID 999999999 which is a reasonable
heuristic. The concurrency test (multiple intents) is present. Missing: no
test for the 24-hour age-based staleness check, and no test for corrupt intent
file handling (the `tracing::warn` branch on line 109).

**`src/lock.rs` (3 tests):** Covers the essentials: exclusive conflicts,
shared compatibility, shared-vs-exclusive conflict. These are correct and
sufficient for the locking semantics.

**`tests/integration.rs` (13 tests):** All of these test error paths or empty
states. Not a single test exercises a successful `create`, `fork`, `shelve`,
or `destroy` flow end-to-end. The doctor tests only cover the clean state and
orphaned-data detection. These are "does the CLI not crash on bad input" tests,
not "does the CLI do the right thing on good input" tests.

### What is missing

The gap is enormous and concentrated in the most dangerous place. Let me be
blunt about this.

**1,847 lines of completely untested command logic.** This includes:

- `create.rs` (212 lines) -- The entire bench creation flow: repo flag
  parsing dispatch, name collision detection, directory tree creation,
  repo cloning (URL vs local path), jj initialization, remote stripping,
  prompt copying, metadata writing, rollback guard coordination. The
  `is_url()` function on line 205 is a particularly interesting untested
  function -- its heuristic (`source.contains("@") && source.contains(":")`)
  will match strings like `user@host:repo` but also strings like
  `foo@bar:baz` that are not SSH URLs. Whether that matters depends on
  context, but you would not know without a test.

- `attach.rs` (148 lines) -- Lock acquisition ordering (global then
  per-bench), state transitions (shelved to active on attach), VM
  double-attachment prevention (both directions: VM-to-bench and
  bench-to-VM), intent logging, symlink creation, ephemeral clearing,
  VM start with rollback on failure.

- `detach.rs` (136 lines) -- Similar lock ordering, symlink target
  validation before removal (the three-way match on lines 94-121 that
  handles target match, mismatch, and read failure), VM stop.

- `destroy.rs` (110 lines) -- Lock-then-read ordering to prevent TOCTOU,
  VM attachment check, unmerged workspace check (unless `--force`), intent
  logging, data and metadata removal.

- `doctor.rs` (262 lines) -- The entire consistency checker: meta/data
  cross-referencing, orphan detection and repair, symlink health checking,
  VM state correlation, stale intent recovery. This is arguably the most
  important command to test because it is the one users run when things go
  wrong.

- `merge.rs` (190 lines) -- Temp remote setup and teardown, fetch, dry-run
  log display with fallback to FETCH_HEAD, live rebase with abort on
  conflict.

- `fork.rs`, `shelve.rs`, `sync.rs`, `list.rs`, `status.rs` -- All untested.

- `helpers` module in `mod.rs` (209 lines) -- `read_meta`, `write_meta`,
  `list_bench_names`, `scan_vm_attachments`, `find_vm_for_bench`,
  `find_bench_for_vm`, `resolve_writable_repo`. These are the shared
  building blocks that every command uses. They are tested only indirectly
  through the integration tests, and only on the error paths.

- `exec.rs` (367 lines) -- The `VmManager` trait and `TestVmManager` exist
  but are never used in any test. The `run_with_vm_manager` entry points on
  `attach.rs` and `detach.rs` exist for exactly this purpose, yet no test
  calls them.

### Risk profile

The risk is concentrated in state transitions and crash recovery. This is a
tool that manages persistent directory trees and coordinates with systemd.
The failure modes that matter most are:

1. **Partial operations** -- A `create` that crashes after cloning some repos
   but before writing metadata leaves an orphaned data directory. The
   `RollbackGuard` is supposed to prevent this, but nothing tests the guard's
   integration with the create flow.

2. **Intent log recovery** -- The `doctor --fix` path calls `intent::recover`,
   which dispatches on operation type and phase. Each branch does different
   cleanup (remove symlink, stop VM and remove symlink, remove data and
   metadata). None of this is tested.

3. **Lock ordering violations** -- The documented lock ordering (global,
   per-bench, source-repo) is enforced by convention in each command. A test
   that exercises concurrent operations would catch ordering mistakes.
   Currently there are no such tests.

4. **Symlink target validation** -- The `detach` command validates that the
   symlink target matches the expected bench data directory before removal.
   This is a safety check that prevents detaching the wrong bench. It is
   not tested.

5. **State machine violations** -- Shelving an already-shelved bench should
   error. Attaching to a bench that already has a different VM should error.
   Destroying a bench with an attached VM should error. These invariants are
   only partially covered by integration tests checking error messages for
   nonexistent benches.

---

## 2. Where Property-Based Testing Adds Real Value vs. Where It Is Overkill

I have strong opinions on this. Property-based testing is not a universal
hammer. It shines when there are rich input spaces where hand-picked examples
miss important cases, and when there are clear properties that should hold
for all inputs. It is overkill when the function under test has a small,
easily-enumerated input space, or when the interesting behavior is in the
side effects rather than the return values.

### Where PBT genuinely adds value in this project

**1. `parse_repo_flag` -- High value.** This function has a non-trivial
parsing grammar: `<source>:<mode>[:<name>]` where the source itself can
contain colons (URLs, SSH paths). The right-to-left scanning strategy is
clever but exactly the kind of thing where edge cases hide. You have 5
hand-picked tests; I would bet money that a property-based test finds a
case you missed. Specifically, the interaction between sources containing
`:rw` or `:ro` as substrings and the right-to-left scan deserves fuzzing.

**2. `derive_repo_name` -- Moderate value.** The function handles trailing
slashes, `.git` suffixes, and the empty-string fallback. A generator that
produces realistic-looking paths and URLs would quickly explore the corners
(double slashes, `.git.git`, paths that are entirely slashes, etc.).

**3. Serialization roundtrips (`BenchMeta`, `IntentLog`) -- High value.**
This is the classic property-based testing use case. You have one hand-crafted
roundtrip test for `BenchMeta`. A PBT approach would generate arbitrary
`BenchMeta` values (varying numbers of repos, different states, optional
fields present or absent, Unicode in names and descriptions, edge-case
timestamps) and verify that `toml::to_string` followed by `toml::from_str`
produces an equivalent value. This catches serde attribute bugs, TOML
encoding edge cases, and optional-field handling. The same applies to
`IntentLog` with its tagged enum `Operation`.

**4. Config resolution precedence -- Moderate value.** The `resolve_config_with_env`
function has a 4-level precedence chain (flag > env > config file > default)
for two independent settings. A property-based test can generate all
combinations of `Some`/`None` for each layer and verify that the highest-priority
non-`None` value wins. This is a good fit for the `compose` or `combinators`
generators in hegel-rust.

**5. `expand_tilde` -- Low-to-moderate value.** Small input space, but a
PBT that generates paths with and without `~/` prefixes and `Some`/`None`
for home would be cheap to write and catches the edge case where `path == "~"`
with `home == None` returns `PathBuf::from("~")` -- which may or may not be
intended.

### Where PBT is overkill or wrong-shaped

**1. Lock semantics.** The three tests in `lock.rs` are sufficient. The
behavior is binary (locked or not) and the interesting cases are all
pair-interactions (exclusive-exclusive, shared-shared, shared-exclusive).
PBT would just generate the same three cases with random file paths, adding
nothing. The real risk in locking is ordering, which is a concurrent
integration concern, not a single-lock-property concern.

**2. `RollbackGuard`.** Two states: armed and disarmed. The two existing
tests cover both. PBT adds nothing.

**3. Command modules (create, attach, detach, etc.).** These are orchestration
code with heavy side effects (filesystem operations, subprocess calls, lock
acquisition). The right testing approach here is *not* property-based testing.
It is:
  - Unit tests with dependency injection (the `VmManager` trait is already set up
    for this but unused)
  - Integration tests against a real temporary directory tree
  - Possibly stateful/model-based testing for the lifecycle state machine
    (more on this below)

**4. `exec.rs` subprocess wrappers.** These are thin wrappers around
`std::process::Command`. Testing them means either mocking the subprocess
(which tests the mock, not the code) or running real git commands (which is
an integration test). PBT does not help here.

**5. The `CommandOutput` trait implementations.** These format data for
display. Testing them means snapshot-testing the output or checking for
specific substrings. PBT could generate arbitrary `BenchMeta` values and
verify that the JSON output round-trips through serde_json, but the value
is marginal.

### The special case: stateful testing

There is one area where PBT could add enormous value but requires a specific
technique: **stateful testing of the bench lifecycle**.

Hegel-rust has a `stateful.rs` module. In Hypothesis, stateful testing
(via `RuleBasedStateMachine`) is how you test that a sequence of operations
on a stateful system maintains invariants. For this project, the state
machine is:

- States: {nonexistent, active, shelved, active+attached}
- Operations: create, fork, attach, detach, shelve, destroy, doctor
- Invariants: meta/data consistency, symlink correctness, no orphaned
  data, lock ordering

A stateful PBT would generate random sequences of bench operations and
check that invariants hold after each step. This is the highest-value
PBT application for this project, but it requires significant test
infrastructure (a harness with a temp directory, a `TestVmManager`, and
a model of expected state to compare against).

---

## 3. Specific Property Ideas

### 3.1 Parsing properties

**Property: `parse_repo_flag` roundtrip.**
For any generated source string (containing colons, slashes, dots), mode
in {rw, ro}, and optional name: construct the spec string, parse it, and
verify the fields match.

```
// Pseudo-property:
// Given: source with no internal ":rw" or ":ro" suffix, mode in {"rw", "ro"}, optional name
// When: spec = format!("{source}:{mode}") or format!("{source}:{mode}:{name}")
// Then: parse_repo_flag(spec) returns matching source, writable, explicit_name
```

This is the "there and back again" pattern. The generator should produce
sources containing colons (to stress the right-to-left scanning) and sources
containing the literal strings "rw" and "ro" as substrings.

**Property: `parse_repo_flag` rejects strings without mode.**
For any string that does not contain `:rw` or `:ro` as a colon-delimited
segment, `parse_repo_flag` should return `Err`.

**Property: `derive_repo_name` never returns empty string.**
For any input string, `derive_repo_name` returns either a non-empty string
or "unnamed-repo".

**Property: `derive_repo_name` strips `.git` suffix idempotently.**
`derive_repo_name(s) == derive_repo_name(derive_repo_name(s) + ".git")` --
wait, this is not quite right because `derive_repo_name` takes a path, not a
name. Better: `derive_repo_name(s)` never ends with `.git`.

### 3.2 Serialization roundtrip properties

**Property: `BenchMeta` TOML roundtrip.**
For any generated `BenchMeta` value, `toml::from_str(toml::to_string(m))` is
equivalent to the original (modulo `DateTime` precision). This requires a
generator for `BenchMeta` that produces:
- Arbitrary bench names (including Unicode, whitespace, empty strings)
- 0..N `RepoSpec` entries
- `BenchState` in {Active, Shelved}
- Optional description, last_active, last_merged
- Schema version in a reasonable range

**Property: `IntentLog` TOML roundtrip.**
Same pattern. The `Operation` enum is tagged with `#[serde(tag = "type")]`
which has known edge cases with certain field values. A generator should
produce all four operation variants.

**Property: Schema version validation.**
For any `BenchMeta` with `schema > CURRENT_SCHEMA`, `helpers::read_meta`
should return `Err(UnsupportedSchema { .. })`. For `schema <= CURRENT_SCHEMA`,
it should succeed (assuming the file is otherwise valid).

### 3.3 Filesystem properties

**Property: `atomic_write_file` is atomic.**
For any byte content and any pre-existing file content at the target path,
after `atomic_write_file` succeeds, the file contains exactly the new content.
After `atomic_write_file` fails (e.g., if we make the directory read-only),
the file contains the old content. No intermediate state is observable.

The "no intermediate state" part is hard to test properly without
fault injection, but the basic "content matches" property is easy and
worthwhile.

**Property: `atomic_write_file` leaves no temp files.**
For any sequence of `atomic_write_file` calls to the same directory, no
`.tmp` files remain afterward. This is already tested with one call; a PBT
version would try many calls in sequence.

**Property: `atomic_symlink` always leaves a valid symlink.**
For any target path and link path (in the same directory), after
`atomic_symlink` succeeds, `std::fs::read_link(link_path)` returns the
target. This should hold even if the link already exists and points elsewhere.

**Property: `clear_directory` preserves the directory.**
For any directory containing an arbitrary tree of files and subdirectories,
after `clear_directory`, the directory exists and is empty. The generator
should produce nested directory structures.

### 3.4 Config resolution properties

**Property: Flag always wins.**
For any combination of `flag_root`, `env.bench_root`, `config_file.root`, and
default, if `flag_root` is `Some(x)`, then `config.root` starts with `x`
(modulo tilde expansion).

**Property: Precedence is total ordering.**
For the resolution chain [flag, env, config_file, default], the result is
always the value from the highest-priority source that is `Some`. This can
be expressed as: for any two levels where the higher one is `Some(x)` and
the lower one is `Some(y)` where `x != y`, the result is `x`.

**Property: `expand_tilde` is idempotent on absolute paths.**
For any path that starts with `/`, `expand_tilde(path, home)` returns the
path unchanged, regardless of `home`.

### 3.5 State machine properties (stateful testing)

**Invariant: meta/data consistency.**
After any sequence of {create, fork, destroy, shelve} operations, every
entry in `meta/` has a corresponding directory in `data/`, and vice versa.
This is exactly what `doctor` checks, so the property is: after any
operation sequence, `doctor` reports zero issues.

**Invariant: `destroy` is final.**
After `destroy(name)`, `read_meta(name)` returns `BenchNotFound`.

**Invariant: `shelve` is idempotent (in error).**
`shelve(name)` on an already-shelved bench returns an error. The state
does not change.

**Invariant: `fork` produces independent copies.**
After `fork(a, b)`, destroying `a` does not affect the ability to
`read_meta(b)`.

### 3.6 Intent log properties

**Property: Intent files have predictable naming.**
For any operation and PID, the intent filename starts with `.intent.`
and contains the operation tag and PID. This is a structural property
that ensures `check_stale_intents` can find intent files by prefix.

**Property: Write-then-check-stale with own PID returns empty.**
For any `IntentLog` with `pid == std::process::id()`,
`write_intent` followed by `check_stale_intents` returns an empty
list (because our PID is alive).

**Property: Write-then-clear-then-check returns empty.**
For any `IntentLog`, write, clear, then check returns empty. Regardless
of PID.

---

## 4. How hegel-rust Fits

### The good

Hegel-rust is modeled on Hypothesis, which means it uses the draw-based
approach to test case generation. This is the right design. The draw-based
API means you can compose generators sequentially and conditionally, which
matters for generating complex structures like `BenchMeta` where the repos
list has variable length and each repo has correlated fields.

The `#[hegel::test]` attribute is a clean integration point for Rust.
Writing `tc.draw(gs::integers::<u32>())` is natural and avoids the
`proptest!` macro gymnastics that make proptest tests hard to read.

The `stateful.rs` module is intriguing. If it provides something
analogous to Hypothesis's `RuleBasedStateMachine`, it is exactly what
this project needs for lifecycle testing. Hypothesis stateful testing
has found more real bugs per line of test code than any other technique
I know of, and the bench lifecycle is a textbook fit.

The automatic shrinking is critical. When a test finds that a sequence
of 15 bench operations leaves an orphaned data directory, you need
shrinking to tell you that the minimal case is "create, then crash
during destroy." Without shrinking, you are staring at 15 operations
trying to figure out which ones mattered.

The time generators (`time.rs`) are useful for this project.
`BenchMeta` has `DateTime<Utc>` fields, and `IntentLog` has a `started`
timestamp that is compared against `Utc::now()` for the 24-hour
staleness check. Generating edge-case timestamps (epoch, far future,
exactly 24 hours ago) is valuable.

### The concerns

**External dependency chain.** Hegel-rust depends on a Python-based
`hegel-core` server installed via `uv`. For a systems-level Rust CLI
tool, adding a Python runtime dependency to the test suite is a
significant friction increase. The `native` feature flag exists but
is described as "strictly worse" and incomplete. I would want to
evaluate whether the native backend is sufficient for the generators
this project needs (integers, strings, vecs, structs) before
committing to the Python server dependency. If the native backend
covers the basics, use it. If not, the Python dependency is acceptable
for development machines but will cause CI headaches.

**Beta status.** The project describes itself as beta with potential
breaking changes. For a project with 38 tests looking to grow to
100+, adopting a testing framework that might change its API is a
moderate risk. Pin the version tightly and write a thin wrapper layer
over the generators you use, so that framework API changes are isolated.

**Generator coverage.** The generators listed (integers, strings, vecs,
tuples, collections, time, combinators) cover the basics. What is missing
for this project:
- No `PathBuf` generator (needed for filesystem property tests)
- No enum generator (needed for `BenchState`, `Operation`, etc.)
- No `Option<T>` generator (needed for optional fields everywhere)

These are easy to build from the combinators, but you will need to
write custom generators for `BenchMeta`, `IntentLog`, `Operation`,
`RepoSpec`, `RepoFlag`, etc. This is normal -- in Hypothesis, you
would write custom `@st.composite` strategies for domain types. In
hegel-rust, you would use the compose/combinator generators.

### Comparison with proptest

Proptest is the mature alternative in Rust. It has a larger generator
library, more community usage, and no external dependencies. If the
Python dependency is a dealbreaker, proptest is the pragmatic choice.
However, proptest's shrinking is less effective than Hypothesis-style
shrinking (it shrinks the random seed, not the generated value), and
proptest's macro-based API is less composable than the draw-based
approach. Hegel-rust's design is better; whether the implementation
is mature enough is the question.

My recommendation: **start with hegel-rust using the native feature
flag.** If the native backend proves insufficient, either switch to
the Python backend or fall back to proptest. Write your generators in
a separate module so the switch is low-cost.

---

## 5. Testing Strategy Recommendations

Prioritized by risk reduction per unit of effort.

### Priority 1: Integration tests for the happy path (Week 1)

The single highest-value improvement is adding integration tests that
exercise the successful paths of the core commands. You have the
infrastructure (`bench_cmd` helper, `TempDir`, `assert_cmd`). You need:

1. **Create a bench with a local repo, then verify it exists.**
   This requires a real git repo in a TempDir as the source. Initialize
   it with `git init && git commit --allow-empty -m "init"`.
   Then `bench create test-bench --repo /path:rw`. Verify exit code 0.
   Verify metadata file exists at `root/meta/test-bench.toml`. Verify
   data directory exists. Verify the repo was copied.

2. **Create, then list, then status.** Verify list shows the bench.
   Verify status shows correct state.

3. **Create, then shelve, then verify state is shelved.** Use `--format json`
   and parse the output to verify state.

4. **Create, then destroy, then verify gone.** Verify list is empty.
   Verify doctor reports no issues.

5. **Create, then fork, then verify both exist independently.**

6. **Doctor on a healthy state.** Already covered, but add a test for
   `doctor --fix` on a state with intentional orphans.

This does not require hegel-rust or any PBT framework. These are
example-based integration tests that cover the paths where 100% of
the value is today.

### Priority 2: Unit tests for helpers and command logic (Week 2)

The `helpers` module is the shared foundation. Test it directly:

1. **`read_meta` / `write_meta` roundtrip.** Write a `BenchMeta` to
   a TempDir, read it back, verify equality.

2. **`read_meta` with schema version > CURRENT_SCHEMA.** Verify
   `UnsupportedSchema` error.

3. **`list_bench_names` with multiple benches.** Verify alphabetical sort.

4. **`scan_vm_attachments` with symlinks.** Create symlinks in a
   TempDir and verify the returned map.

5. **`resolve_writable_repo` with 0, 1, and 2 writable repos.** Verify
   auto-selection, error on ambiguity, error on zero.

6. **`find_vm_for_bench` and `find_bench_for_vm` with and without
   symlinks.** These are thin wrappers but they drive critical logic.

Then test the command modules using the `VmManager` trait:

7. **`attach::run_with_vm_manager` with `TestVmManager`.** Verify it
   calls stop then start. Verify symlink creation. Verify intent
   logging. Verify shelved-to-active transition.

8. **`detach::run_with_vm_manager` with `TestVmManager`.** Verify it
   calls stop. Verify symlink removal. Verify target validation.

### Priority 3: Property-based tests for parsing and serialization (Week 3)

This is where hegel-rust enters. Add it to `[dev-dependencies]`:

```toml
hegeltest = { version = "...", features = ["native"] }
```

Write the following property tests:

1. **`parse_repo_flag` roundtrip property.** (Section 3.1 above)
2. **`derive_repo_name` never-empty property.** (Section 3.1 above)
3. **`BenchMeta` TOML roundtrip.** (Section 3.2 above)
4. **`IntentLog` TOML roundtrip.** (Section 3.2 above)
5. **Config resolution precedence property.** (Section 3.4 above)

These five property tests will likely find 1-3 real bugs (my
experience with Hypothesis across hundreds of projects is that
serialization roundtrip tests find bugs about 60% of the time on
first run).

### Priority 4: Filesystem property tests (Week 4)

Write property tests for `src/fs.rs`:

1. **`atomic_write_file` content-matches property.**
2. **`atomic_write_file` no-temp-files property.**
3. **`atomic_symlink` always-valid property.**
4. **`clear_directory` preserves-directory property.**

These require generating byte arrays and directory structures, which
is straightforward with hegel-rust's vec and integer generators.

### Priority 5: Stateful lifecycle testing (Weeks 5-6)

If hegel-rust's `stateful.rs` module is functional, build a stateful
test for the bench lifecycle:

1. Define a model: a `HashMap<String, ModelBench>` tracking expected
   state (exists, active/shelved, attached VM).
2. Define operations: create, fork, destroy, shelve, attach, detach.
3. After each operation, run `doctor` and verify zero issues.
4. After each operation, verify the model matches reality (metadata
   exists where expected, state is what is expected).

If `stateful.rs` is not ready, you can build this manually: generate
a `Vec<Operation>` where each operation is chosen from an enum, apply
them sequentially, and check invariants. This is less elegant but
works.

### Priority 6: Concurrency tests (Stretch)

Use `std::thread::spawn` to run multiple command sequences in parallel
against the same root directory. Verify that lock contention errors are
returned (not data corruption). This does not need PBT -- a fixed
concurrent scenario is sufficient.

---

## 6. Common Testing Mistakes to Avoid

### Mistake 1: Testing the mock, not the code

The `TestVmManager` exists and records calls. That is good. The mistake
I see in many projects is writing tests that verify "the mock was called
with the right arguments" without verifying that the filesystem state
is correct. The mock is a tool for controlling one dependency. The
assertions should be on the actual outcomes: Does the symlink exist?
Is the metadata updated? Is the intent file cleared?

### Mistake 2: Overfitting property tests to the implementation

A property test for `parse_repo_flag` should NOT be:
```
// BAD: this just re-implements the parser
let result = parse_repo_flag(input);
let parts: Vec<&str> = input.rsplitn(3, ':').collect();
assert_eq!(result.source, parts[2]);
```

The property should be about the *semantics*, not the *mechanics*:
"if I construct a valid spec string from known components, parsing it
recovers those components." The test constructs the input from the
answer, not the other way around.

### Mistake 3: Not using `assume!` / filtering properly

In hegel-rust (as in Hypothesis), you will generate values that do not
satisfy preconditions. For example, when testing `parse_repo_flag`
roundtrip, you need the source string to not end with `:rw` or `:ro`.
The right approach is to filter at generation time (construct sources
that cannot end with a mode string), not to `assume!` away most
generated values. Excessive filtering makes tests slow and tells you
nothing.

### Mistake 4: Ignoring the `#[should_panic]` trap

Do not use `#[should_panic]` for error-case testing. This project
uses `Result<(), BenchError>` throughout, which is good. Test error
cases by matching on the error variant:
```rust
match result {
    Err(BenchError::BenchExists { name }) => assert_eq!(name, "test"),
    other => panic!("expected BenchExists, got {:?}", other),
}
```

### Mistake 5: Flaky filesystem tests

Filesystem tests that depend on timing (e.g., "sleep 1 second then
check if the file was written") are flaky by construction. The intent
log staleness check based on `Utc::now()` is a potential source of
flakiness. When testing the 24-hour staleness threshold, construct
an intent with a `started` timestamp explicitly set to 25 hours ago.
Do not rely on test execution speed.

### Mistake 6: Testing JSON output with string matching

Several integration tests use `predicate::str::contains("\"benches\"")`.
This is fragile. If the JSON format changes (e.g., pretty-print vs
compact), the test breaks. Better: parse the output as JSON and assert
on the structure:
```rust
let output = cmd.output().unwrap();
let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
assert!(json["benches"].is_array());
```

### Mistake 7: Not testing error messages

This project has excellent error messages with actionable suggestions
(e.g., "To detach: bench detach {name}"). These are part of the user
interface and should be tested. But test them with structured error
variant matching, not string matching on stderr. The `BenchError::error_kind()`
method is exactly the right hook for this.

### Mistake 8: Writing property tests without thinking about the property

The most common mistake with PBT is writing a test where the property
is just "it does not crash." That is the *weakest* possible property.
A good property test for `atomic_write_file` does not just verify
"it runs without error." It verifies "the file content matches the
input AND no temp files remain AND the file existed continuously
(no window of absence)." Each conjunct makes the test exponentially
more powerful.

---

## Summary

The current test suite covers the low-level utilities well but has a
near-total gap in command-level testing. The immediate priority is
example-based integration tests for the happy paths. Property-based
testing with hegel-rust adds the most value for parsing, serialization
roundtrips, and (eventually) stateful lifecycle testing. It is overkill
for locks, guards, and subprocess wrappers.

The project has good testability infrastructure already in place:
`ConfigEnv` for config testing, `VmManager` trait for VM mocking,
`TempDir` usage everywhere, `--root`/`--mount-dir` flags for
integration tests. The gap is not in infrastructure -- it is in
actually writing the tests.

The `TestVmManager` is a loaded gun sitting in a drawer. Take it out
and use it.

---

*David MacIver, May 2026*
