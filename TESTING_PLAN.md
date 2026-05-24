# jig testing & simplification plan

This plan hardens the parts of `jig` that the test suite currently leaves
under-covered, while **deliberately simplifying two areas** so the hardest-to-test
behaviour is removed rather than tested around. It descends from a test-design
review whose headline finding was: *test-suite strength is inversely correlated
with the design's emphasis* — the lock hierarchy, crash recovery, and the
merge/rebase machinery (the loudest parts of `DESIGN.md`) had the least coverage.

Two product decisions drive the simplifications:

1. **Concurrent `jig` invocations are not a goal.** Operations are fast; we do not
   need to support many instances racing. → collapse the lock hierarchy.
2. **`jig merge` only needs to fast-forward.** Any non-fast-forward case prints a
   hint (use `jig sync` + rebase inside the VM, and/or the repo paths for a manual
   merge) and exits non-zero. → delete the rebase path.

## Conventions for executing this plan

- **Authoritative docs:** `DESIGN.md` and `CLAUDE.md`. Update `DESIGN.md` whenever a
  phase changes documented behaviour (locking model, merge semantics).
- **Build/test:** `cargo` is not on `PATH`; use `nix develop --command cargo …`.
  - `nix develop --command cargo test` — unit + integration + property.
  - `nix build` — full sandboxed build (clippy `-D warnings` + tests). **Run before
    treating any phase as done.** It runs with no `$HOME`, no network, no systemd.
- **Nix flake gotcha:** new files are invisible to `nix build` until tracked —
  run `jj file track <path>` for every file you create.
- **Version control:** jj. **Each logical change is its own commit** (`jj describe`
  then `jj new`). End every commit message with:
  `Co-Authored-By: Claude Opus 4.7 <noreply@anthropic.com>`
- **Hermeticity rule (unchanged):** tests must not depend on `$HOME`, network, a
  global gitconfig, or systemd. Inject `ConfigEnv`, pass git identity via `-c`
  flags, use the `/bin/sh` fake VMM.

---

## Phase 1 — Collapse locking to a single global lock *(code simplification)*

**Why:** Locking is currently both complex *and* inconsistent — `attach`/`detach`/
`destroy` take global + per-jig; `merge` takes shared-per-jig + a source-repo lock;
`sync`/`fork` take only a shared per-jig lock; `create` pre-creates both lock files
via a separate path; `doctor --fix` takes nothing while it mutates. The design's
three-level ordered hierarchy exists to prevent deadlock — the single most
untestable claim in the system. One lock removes the ordering, and therefore the
deadlock, by construction.

**Changes**
- Every **mutating** command — `create`, `fork`, `destroy`, `attach`, `detach`,
  `merge`, `sync` — acquires exactly one lock: `<root>/.lock`, **exclusive,
  non-blocking**, failing fast with **exit code 2** (`LockContention`) when held.
- `doctor` acquires it **only when `--fix`** is passed. Plain `doctor`, `list`,
  `status` remain lock-free.
- `lock.rs`: delete `jig_lock_path`, `source_repo_lock_path`, and
  `try_acquire_shared` (everything is exclusive now). Keep `global_lock_path`,
  exclusive `try_acquire`, and the permission-recovery logic.
- Add `helpers::with_global_lock(config, |.| { … })` so all commands acquire it
  identically; remove the per-command lock-dir boilerplate.
- Update `DESIGN.md` "Concurrency" to describe a single global lock and state the
  tradeoff: **all mutations serialize on one lock, even across unrelated jigs.**

**Tests**
- Replace the (never-written) multi-process deadlock test with one contention
  test: hold `<root>/.lock`, invoke a mutating command, assert exit code 2 and no
  state change. A 2-process `assert_cmd` variant is fine since there is no ordering
  to get wrong.
- Confirm the existing lifecycle/integration suites still pass against the single
  lock.

**Done when:** `lock.rs` exposes only the global lock; all mutating commands route
through `with_global_lock`; `doctor --fix` takes it; `nix build` is green.

---

## Phase 2 — Fast-forward-only merge *(code simplification)*

**Why:** `merge.rs` holds the most intricate git logic in the project and currently
has **no unit tests**; only the fast-forward and dry-run paths are reached via
integration. The rebase/conflict/bare-repo branches are the riskiest and least
covered. We delete them.

**Changes** (in `merge.rs` `do_merge`)
- Keep the fast-forward path (`update-ref`) unchanged.
- On non-fast-forward (diverged history): **do not rebase.** Remove the
  `git rebase --onto` block, the conflict → `rebase --abort` cleanup, and the
  bare-repo rejection. Instead print a hint and **exit non-zero** (a distinct,
  documented error — not a hard internal error, not exit 0). The hint must include:
  - that the branch cannot be fast-forwarded because history diverged;
  - the jig repo path and the source repo path (for a manual merge);
  - the suggestion to run `jig sync <jig> [--repo …]` and rebase inside the VM, then
    retry `jig merge`.
- `--dry-run`: report either "would fast-forward …" or "diverged — would not merge".
- Update `DESIGN.md` "Merging changes back to source": merge is fast-forward-only;
  document the diverged-case behaviour and non-zero exit.

**Tests** (`merge.rs` gains a `#[cfg(test)]` module and/or integration cases)
- Fast-forward merge advances the source ref (exists — keep).
- **Diverged history** → hint printed, **source repo unchanged**, expected non-zero
  exit code. (new)
- `--dry-run` on a diverged history reports divergence and modifies nothing. (new)

**Done when:** the rebase code is gone, the diverged path is covered, `nix build`
is green.

---

## Phase 3 — Fix the latent intent-phase bug + real crash-injection harness *(correctness; highest value)*

**The bug:** `attach::run_with_vm_manager` writes its intent once as
`AttachPhase::SymlinkUpdated` and never advances it. If the process dies *after*
`vm_mgr.start()` but *before* `clear_intent`, recovery reads `SymlinkUpdated` and
only removes the symlink — leaving an **orphaned, still-running VM** pointed at a
vanished mount. The `VmStarted` recovery arm (which stops the VM) is therefore dead
code in production, exercised only by simulation.

**The fix** (`attach.rs`)
- Write `SymlinkUpdated` → create symlink → **rewrite the intent to
  `AttachPhase::VmStarted`** → `vm_mgr.start()` → `clear_intent`. `intent_filename`
  keys on jig + vm (not phase), so the rewrite overwrites in place. A crash in the
  post-start window now recovers by stopping the VM *and* removing the symlink.

**The harness** (so the fix is *demonstrated*, not simulated)
- Add a fault hook, e.g. `fault::maybe_abort(label: &str)` that calls
  `std::process::abort()` when env `JIG_FAULT_INJECT == label`. **Compiled into
  release builds** (no cargo feature gate); cost is one env lookup at a few labelled
  points. Document it as an internal/testing hook.
- Place labels at the dangerous points in `attach`, `detach`, `destroy`, `create`
  (e.g. `after_symlink`, `after_vm_start`, `after_data_removed`).
- Crash test (via `assert_cmd` + the fake VMM): spawn `jig attach` with
  `JIG_FAULT_INJECT=after_vm_start`; it aborts leaving an intent + symlink +
  "running" fake VM. Then run any `jig` command (triggers startup recovery); assert
  the symlink is gone **and** the fake VM was stopped. This test fails before the
  fix and passes after.
- Add at least one more crash test for a `destroy`/`create` label to exercise that
  recovery path for real.

**Done when:** the attach intent advances to `VmStarted`; the fault hook exists and
is labelled; crash tests prove recovery (including stopping the VM); `nix build`
green.

---

## Phase 4 — Make the lifecycle state machine adversarial *(test)*

**Why:** `lifecycle_tests.rs` generates only precondition-satisfying commands, so it
never drives the system into an error and never minimizes a failure. It is a
thorough happy-path test in a model's clothing.

**Changes** (`lifecycle_tests.rs`)
- Have the generator occasionally emit a **precondition-violating** command:
  attach an already-attached VM, destroy a jig with a VM attached, double-create,
  fork onto an existing name. Assert each is rejected with the **expected
  `JigError` variant** and that on-disk state is unchanged (the existing five
  invariants encode "unchanged").
- Port the runner from the hand-rolled `StdRng` + fixed-seed loop to a `proptest!`
  strategy so failing sequences **shrink** to a minimal counterexample.
- The model stays single-threaded — with one global lock there is no interleaving
  to model, so this now matches the real concurrency model rather than implying a
  richer one.

**Done when:** the model exercises rejection paths, runs under proptest with
shrinking, and `nix build` is green.

---

## Phase 5 — A jj-colocated test fixture *(test)*

**Why:** every fixture is plain git, so `jj git export`/`import` short-circuit to
`Ok(false)` and the jj-dependent behaviour — the heart of the agent contract — is
untested.

**Changes**
- Add a `create_jj_fixture_repo` helper: `jj git init --colocate`, create a
  workspace, commit via jj. Keep it hermetic (`-c` git identity; no `$HOME`).
- Use it to cover the paths that currently short-circuit:
  - `merge`: jj bookmark → `git export` → git ref → fast-forward.
  - `destroy` unmerged-work check against real bookmarks, including the
    "`jj git export` fails → destroy blocked" branch.
  - `status` / `list --verbose`: per-repo revision counts and diff summaries against
    a real workspace.

**Done when:** jj-colocated paths are exercised by tests and `nix build` is green.

---

## Execution order & ownership

Run as **sequential** focused units of work, each on the same working copy so later
phases build on earlier commits:

1. Phase 1 — locking (foundational; net deletion)
2. Phase 2 — FF-only merge (independent; net deletion)
3. Phase 3 — intent fix + crash harness (the correctness win)
4. Phase 4 — adversarial model (builds on the simplified lock model)
5. Phase 5 — jj fixture (broadest coverage; lowest urgency)

Phases 1–2 reduce code; phases 3–5 add tests where they matter. Each phase ends
with a clean working copy (`jj describe` + `jj new`) and a green `nix build`.

---

# Follow-up phases (6–8)

Phase 5 surfaced a design/implementation divergence and confirmed jj was being
treated as mandatory. These phases close both, then document the final state.

## Phase 6 — Implement `--verbose` jj progress summaries *(feature + tests)*

**Why:** `DESIGN.md` ("jig status" and "jig list --verbose") promises per-repo
progress derived from `jj log`/`jj diff` — number of workspaces, revisions beyond
the initial state, and changed-file counts (status also: insertion/deletion stats).
The implementations in `src/commands/status.rs` and `src/commands/list.rs` query no
jj at all; they report metadata only. Implement the promised behaviour.

**Changes**
- Add a helper (e.g. in `commands/helpers` or a new `commands/progress.rs`) that,
  given a writable repo path, returns a struct of progress metrics by shelling out
  to `jj`. Define each metric **concretely and deterministically** so it is
  testable; document the definition in code:
  - **workspaces:** count via `jj workspace list`.
  - **revisions beyond initial:** a precise, documented revset (e.g. mutable
    commits ahead of the trunk bookmark) — pick one and assert exact counts in tests.
  - **changed files / stats:** from `jj diff --stat` (or equivalent) against the
    trunk; status reports insertions/deletions, list reports a count.
- Wire into `status` (per writable repo) and `list --verbose` (per writable repo
  per matching jig). Add the fields to BOTH the human and the JSON output; the JSON
  schema additions are part of the contract.
- `list --verbose` should query repos in parallel across jigs (DESIGN says so) —
  acceptable to use a simple `std::thread::scope`; keep it correct first.
- **Graceful degradation (forward-compat with Phase 7):** if the repo is not
  colocated or a jj query fails, omit/zero the metrics with a clear marker rather
  than erroring. Do not let a missing/failed jj break `status`/`list`.

**Tests** (use the Phase 5 `create_jj_fixture_repo` + hermetic jj harness)
- A jig with a colocated repo, a workspace, and N commits beyond trunk: assert
  `status --format json` and `list --verbose --format json` report the exact
  workspace count, revision count, and changed-file count. Structural JSON
  assertions, not string matching.
- A plain-git (non-colocated) repo: assert metrics degrade cleanly and the command
  still succeeds.

**Done when:** status/list --verbose report real jj-derived progress, the metrics
are covered by exact-count tests, degradation is covered, `nix build` is green, and
`DESIGN.md` matches the implementation.

## Phase 7 — Make jj optional: jig works correctly with no jj installed *(robustness + tests)*

**Why:** `jig create` runs `jj git init --colocate` and several commands shell out
to `jj`. jig should degrade gracefully on a host without jj — plain-git repos must
still create, merge (fast-forward), sync, destroy, status, and list correctly.
README currently lists jj as a hard requirement; that should become optional.

**Changes**
- Audit every `jj` invocation site (`exec::jj::*` and callers in `create`,
  `destroy`, `merge`, and the Phase 6 progress helper). Ensure a missing `jj`
  binary (spawn fails with `NotFound`) is handled the same graceful way as "repo is
  not colocated": skip the jj step, log at info/debug, never surface a hard error
  for plain-git workflows. `create` must succeed and leave a usable plain-git repo.
- Introduce a small, honest test seam to simulate absence deterministically under
  `nix build` (PATH filtering is unreliable here because jj and git share a profile
  bin dir). Preferred: resolve the jj program name through one place that honours an
  env override, e.g. `JIG_JJ_BIN` (default `"jj"`); tests set
  `JIG_JJ_BIN=/nonexistent/jj` to force a real spawn `NotFound`. Document it.
- Update README "System requirements" and any DESIGN wording: jj is **optional**
  (recommended for jj workspaces and `--verbose` progress); git is required.

**Tests**
- With `JIG_JJ_BIN` pointing at a nonexistent binary: `create` (writable repo),
  `status`, `list --verbose`, `sync`, fast-forward `merge`, and `destroy` all
  succeed on plain-git repos, with no jj-related error. Assert `--verbose` metrics
  degrade (Phase 6 path) rather than erroring.
- Sanity: the same operations still work WITH jj (existing Phase 5 tests).

**Done when:** every command behaves correctly with jj absent, the no-jj path is
covered by tests that run under `nix build`, docs mark jj optional, `nix build` green.

## Phase 8 — `TESTING.md`: normative developer documentation *(docs)*

**Why:** the `artifacts/` review was a point-in-time critique. Developers need
normative, current guidance instead.

**Changes**
- Write `TESTING.md` at the repo root covering the SAME material as the review but
  as **normative developer documentation of the final, post-Phase-7 state** — not a
  review, not opinion, no persona. Include:
  - how to run the suite (`nix develop --command cargo test`, `--lib`, the property
    and integration binaries) and the mandatory `nix build` gate;
  - the test architecture: the layers (pure unit, property/proptest, filesystem
    module tests, the adversarial model-based lifecycle test, CLI e2e via
    `assert_cmd`, the fake-VMM harness, the `JIG_FAULT_INJECT` crash harness, the
    jj-colocated fixture, the `JIG_JJ_BIN` no-jj seam);
  - the hermeticity rules (no $HOME/network/systemd; ConfigEnv injection; `-c` git
    identity; isolated jj HOME/XDG) and why;
  - what each area verifies and what is intentionally **not** tested and why
    (e.g. power-loss durability, real btrfs reflink, real systemd/virtiofs);
  - how to add a new test in the right layer; conventions for property vs example
    tests; the "seed adversarial inputs alongside random generation" rule.
- Keep it accurate to the code after Phases 1–7 (single global lock, FF-only merge,
  fault hook, adversarial proptest model, optional jj). Reference `TESTING_PLAN.md`
  for history.

**Done when:** `TESTING.md` exists, is accurate to the shipped code, and `nix build`
is green (doc-only, but run it to be safe). The `artifacts/` site is left as-is (a
historical review); `TESTING.md` is the living document.

## Updated execution order

6 → 7 → 8, sequentially, after phases 1–5. Phase 6 implements the feature
defensively; Phase 7 audits the whole jj surface and proves the no-jj path
(including Phase 6's new queries); Phase 8 documents the final state.
