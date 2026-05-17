# Design Review: `bench` CLI

**Reviewer**: Mitchell Hashimoto
**Document**: DESIGN.md (managed benches)
**Date**: 2026-05-17

---

I've read this spec carefully. There's a lot to like here. The core insight
-- persistent workspace state decoupled from ephemeral VM compute -- is the
right abstraction. I built Vagrant around a similar decomposition (project
directory state vs. VM lifecycle), and the problems you're solving are real.
You've clearly lived with the pain of manually managing these workstreams.

That said, I have significant feedback. Some of it is structural. Some of it
is "I built something like this and here's what I wish I'd done differently."

## What's good

**The directory layout is excellent.** Separating `meta/` from `data/` with a
clear security boundary (meta never enters the VM) is the kind of decision
that pays dividends forever. I wish early Vagrant had been this disciplined
about what state the guest could see. The flat `meta/*.toml` design -- one
file per bench, fast to scan -- is exactly right. It's grep-friendly,
merge-friendly, and you can reason about it without loading anything into
memory.

**The symlink indirection for VM attachment is clever and correct.** Avoiding
NixOS config regeneration on every bench swap is a real operational win.
virtiofsd resolving the symlink at startup means you get swappability without
dynamic reconfiguration. This is the kind of design that ops people love
because it's debuggable -- you can just `ls -la` the symlink.

**The agent contract section is strong.** Defining stable paths
(`/bench/prompt.md`, `/bench/repos/writable/`, etc.) as a contract, not just
an implementation detail, is critical. This is exactly how you avoid a
thousand agents each inventing their own bootstrap. The "what agents must not
assume" list is equally valuable. I've seen too many tools where the contract
is implicit and every consumer has to reverse-engineer it.

**Atomicity of `bench create` with rollback is the right call.** All-or-nothing
with cache preservation is exactly how this should work. The user mental model
is: "it either worked or it didn't." No partial states to debug.

## CLI ergonomics

### The command surface is too flat

You have 14 commands at the top level. That's not terrible, but the commands
fall into distinct categories that aren't reflected in the structure:

- **Lifecycle**: create, destroy, activate, deactivate, archive
- **VM**: attach, detach
- **Inspection**: list, search, status, diff, log
- **Code flow**: merge
- **Maintenance**: gc

When I look at `bench --help`, I see a wall of 14 commands with no grouping.
Terraform went through this. Early Terraform had a flat command list that grew
until it was unmanageable. We eventually added grouping, but retrofitting it
was painful.

I'm not saying you need subcommand groups (`bench vm attach`) -- that adds
typing for a tool meant for daily use. But you should use clap's command
grouping in help output. Group the commands visually in `--help` so the user
sees the conceptual structure. clap supports this with `help_heading` on
subcommands.

Something like:

```
Lifecycle commands:
  create        Create a new bench
  destroy       Permanently delete a bench
  activate      Transition to active state
  deactivate    Transition to inactive state
  archive       Transition to archived state

VM commands:
  attach        Attach a VM to a bench
  detach        Detach VM from a bench

Inspection commands:
  list          List all benches
  search        Search benches by name or description
  status        Show detailed bench status
  diff          Show diffs from bench workspaces
  log           Show jj revision history

Code flow commands:
  merge         Export workspace changes to source repo

Maintenance commands:
  gc            Prune unreferenced repo cache entries
```

This costs you nothing in typing but dramatically improves discoverability.

### `--repo` flag syntax is fragile

```
--repo /path/to/local/repo:rw
--repo https://github.com/org/docs.git:ro
--repo <source>:<mode>:<name>
```

Colons in paths are legal on Linux. Colons in URLs are guaranteed (the scheme
separator). Your parser has to disambiguate `https://github.com/org/docs.git:ro`
by finding the *last* colon and checking if what follows is `rw`, `ro`, or a
name. This works, but it's the kind of thing that breaks on edge cases and
surprises users.

I'd steal from how Docker handles this: use clearly delimited flags.

Option A: Separate flags for mode:

```
--repo /path/to/repo --writable
--repo https://github.com/org/docs.git --readonly
```

This doesn't compose well with multiple `--repo` flags though.

Option B: Key-value syntax:

```
--repo source=/path/to/repo,mode=rw
--repo source=https://github.com/org/docs.git,mode=ro,name=docs
```

Option C: Keep the colon syntax but parse from the right. The last segment
after the final colon is the mode (or name if three segments). Document the
parsing rules explicitly and reject ambiguous inputs with clear errors. This
is what you're implicitly doing, but make it explicit and test the edge cases.

I'd lean toward option C with very good error messages. The terse syntax
matters for a tool you use 20 times a day. But document the parsing, and when
in doubt, reject with an error rather than guess.

### `bench detach` takes a bench name, not a VM name

```
bench attach <bench-name> <vm-name>
bench detach <bench-name>
```

This is asymmetric and it'll bite you. The user's mental model when detaching
is often "I need to free up vm-3" not "I need to detach whatever is on
my-feature-bench." They'll have to do `bench list` to find which bench has
vm-3, then `bench detach that-bench`.

Accept both:

```
bench detach <bench-name>    # detach by bench name
bench detach --vm <vm-name>  # detach by VM name
```

Or even just make the positional argument accept either, with the tool
figuring out which one it is. Bench names and VM names are in different
namespaces, so this is unambiguous.

Vagrant learned this lesson. `vagrant halt` takes a machine name, but users
often think in terms of providers or IDs. We added multiple ways to identify
machines because the "right" identifier depends on the user's context.

### Missing: shell completions

The spec doesn't mention shell completions. For a tool with 14 commands, each
taking bench names, VM names, repo names, workspace names, and state filters
as arguments -- completions aren't a nice-to-have, they're essential. clap
generates completions via `clap_complete`. Add a `bench completions <shell>`
command from day one.

I regret not shipping completions in Vagrant 1.0. When we added them later,
users told us it changed how they used the tool.

### Missing: `bench show <name>`

You have `bench status <name>` for operational state, but there's no command
to dump the bench's configuration -- its metadata TOML -- in a human-readable
way. `bench status` shows derived state (workspace counts, disk usage).
Sometimes you just want to see the raw config: what repos are in this bench,
where did they come from, when was it created.

Either make `bench status` include the config, or add `bench show` / `bench
inspect` as a separate command. Terraform has `terraform show` for this
reason -- it dumps the raw state file in a readable format.

## State management and lifecycle

### Three states is the right number, but the transitions are awkward

The lifecycle is:

```
active --[deactivate]--> inactive --[archive]--> archived
                            ^                       |
                            |                       |
                            +-------[activate]------+
                                        ^
                                        |
                            archived ---+
```

No direct `active -> archived` is a deliberate choice. You explain it in the
spec. I understand the reasoning: deactivate clears ephemeral, archive
additionally clears artifacts. By forcing the user through both steps, you
make the data deletion incremental and explicit.

But in practice, this means archiving an old bench is always two commands:

```
bench deactivate my-old-thing
bench archive my-old-thing
```

Nobody will remember this. They'll type `bench archive my-old-thing` on an
active bench and get an error. Then they'll be annoyed.

My suggestion: let `bench archive` work on active benches by performing the
deactivate step implicitly (clearing ephemeral AND artifacts). Print a message
saying what was cleared. The two-step path still exists for users who want to
deactivate first and inspect before archiving, but the shortcut is available.

This is the same philosophy as `bench attach` implicitly activating an
inactive bench -- you already do implicit state transitions where the user's
intent is clear. Apply the same principle here.

### The state machine mixes storage policy with operational state

Your three states (active, inactive, archived) describe what data is
retained. But they're also used to control VM attachment ("only active benches
can have VMs"). This conflates two concerns:

1. **Storage tier**: What data is kept (everything, no ephemeral, no
   artifacts).
2. **Operational readiness**: Whether a VM can be attached.

Right now these are coupled: only "active" benches are operationally ready.
This works for the current design, but consider whether you'll ever want an
archived bench that can be quickly inspected in a VM without going through
activate-attach-detach-deactivate-archive again.

I'm not saying add more states. I'm saying: be aware that you've coupled
these two concerns, and document that it's intentional. If someone asks "why
can't I attach a VM to an archived bench?" the answer should be in the spec.

You partially address this with "attaching a VM to an inactive or archived
bench implicitly activates it first," which is good. But what gets restored
when you activate an archived bench? Ephemeral is cleared, artifacts are
cleared. Activation doesn't restore them. So activation from archived state is
a no-op on data but a metadata state change. That should be stated explicitly.

### File locking with `flock` is correct but underspecified

The spec says "use file locks (`flock`) on `meta/<bench-name>.toml` to
prevent races." Good instinct, but:

- What is the lock granularity? Per-bench (lock on the bench's TOML file) or
  global (lock on the meta directory)?
- Are locks advisory or mandatory? (`flock` is advisory on Linux.)
- What happens when a lock can't be acquired? Block forever? Timeout? Fail
  immediately?
- What about operations that span multiple benches (like `bench list` reading
  all TOML files)?

Terraform uses a state lock with a configurable timeout and a force-unlock
escape hatch. The force-unlock was controversial but necessary -- locks get
stuck in practice (processes crash, SSH connections drop). You need:

```
bench unlock <bench-name>
```

Or at minimum, document that the lock is a `flock` on a specific file so
users can manually clear it if needed.

### No concept of "plan" or dry-run

Several commands have significant side effects: `bench merge` modifies the
source repo, `bench destroy` deletes data permanently, `bench archive`
clears artifacts. None of these have a preview mode.

Terraform's `plan` command is arguably the single most important UX decision
we made. Showing users what *will* happen before it happens builds trust and
prevents mistakes.

At minimum, add `--dry-run` to `bench merge` and `bench destroy`. For merge
especially: show which revisions would be rebased onto which branch, and what
the resulting history would look like, without actually doing it. This is
cheap to implement (you already have to compute this to do the merge) and it
will prevent a category of "oh no I merged the wrong workspace" mistakes.

## Configuration format

### TOML is the right choice

TOML for the metadata files is correct. It's human-readable, human-writable,
well-specified, and Rust has excellent TOML libraries (`toml` crate). The
schema is simple enough that TOML's limitations (no complex nesting) don't
matter. Good call.

### The TOML schema has a subtle problem with `[[repos]]`

```toml
[[repos]]
name = "my-project"
source = "/home/mike/repos/my-project"
writable = true
```

The `[[repos]]` TOML array-of-tables syntax is correct, but the `name` field
is doing double duty: it's both the identifier used for directory naming
(`repos/writable/my-project/`) and the human-readable label. These should be
the same thing, but the spec should state that `name` must be a valid
directory name (no slashes, no spaces, no special characters). Add validation
on bench creation.

Also: consider adding a `path` field that records where the repo was actually
placed in the data directory. If someone renames a repo directory manually
(they will), the metadata becomes inconsistent. Having the path in metadata
makes `bench status` able to detect and report this.

### No global configuration

There's no `~/.config/bench/config.toml` or equivalent. The bench root is
"configurable" but the spec doesn't say how. Environment variable?
Command-line flag? Config file?

You need a global config that sets at minimum:

- Bench root path (default `~/benches`)
- Default VM (for users who only have one)
- Default merge strategy
- symlink base path (currently hardcoded to `/var/lib/bench-mounts/`)

Vagrant has `~/.vagrant.d/` for this. Terraform has `~/.terraformrc`. The
pattern is well-established. Use `~/.config/bench/config.toml` or respect
`$BENCH_CONFIG` or `$XDG_CONFIG_HOME`.

## Abstraction quality

### The bench-VM relationship is right

One bench to zero-or-one VMs. One VM to zero-or-one benches. This is a clean
1:1 optional relationship. The constraint that you must explicitly detach
before re-attaching prevents accidental data loss. This is exactly the right
level of safety.

Compare to Vagrant, where a Vagrantfile could define multiple machines, each
with its own provider. The N:M relationship was powerful but made state
management hellish. Your 1:1 constraint is appropriate for the use case and
dramatically simplifies implementation.

### The merge abstraction is the riskiest part of this design

`bench merge` is doing a lot:

1. Read metadata to find source path
2. Add temporary remote to source repo
3. Fetch from bench copy
4. Rebase/squash/merge onto target branch
5. Remove temporary remote
6. Delete workspace from bench copy

This is six steps, several of which mutate the user's *source* repository
(the real one, not the bench copy). If step 4 succeeds but step 5 fails, the
source repo has a stale temporary remote. If step 5 succeeds but step 6
fails, the workspace still exists in the bench, which could lead to
double-merging.

More importantly: this command modifies a repo that is *outside* the bench
tool's managed state. The source repo at `/home/mike/repos/my-project` is
the user's real project. If `bench merge` corrupts it, the blast radius
extends far beyond the bench system.

Recommendations:

1. **Create a backup ref before merge.** Before doing any rebase/merge
   operation, create a ref like `refs/bench-backup/<bench-name>/<timestamp>`
   pointing at the current branch tip. This makes any merge operation
   reversible.

2. **Make step 6 (workspace deletion) optional or separate.** Don't delete
   the workspace as part of merge. Let the user do `bench workspace forget`
   or similar as a separate action after they've verified the merge is
   correct. Terraform learned this lesson with `terraform taint` -- coupling
   "mark for change" with "actually change" in one command led to mistakes.
   We eventually split them.

3. **Never advance the branch automatically.** Show the user what was merged
   and let them advance the branch themselves, or require `--advance` to do
   it. Advancing `main` automatically is terrifying for a tool that's
   operating on agent-produced code that hasn't been reviewed.

Actually, point 3 is important enough to emphasize: **the default merge
behavior should not advance the target branch.** Rebase the agent's work onto
the target, leave it as a detached head or a named ref, and let the user
inspect before advancing. This is the difference between a tool that helps
you review agent work and a tool that blindly lands agent work.

### `bench diff` and `bench log` are thin wrappers -- that's fine

These are essentially `jj diff` and `jj log` run against the right directory.
The temptation is to build a rich TUI or custom diff viewer. Don't. Thin
wrappers that delegate to jj are the right call. Users already know jj. Let
them pass through jj flags if they want.

Consider supporting `--` passthrough to jj:

```
bench diff my-feature -- --tool difftastic --stat
```

Everything after `--` gets forwarded to the underlying jj command. This is a
well-established CLI pattern and it means you never have to replicate jj's
entire flag surface.

### Missing: `bench clone` / `bench fork`

There's no way to create a bench that's a copy of another bench. This will be
needed constantly: "the agent got 80% of the way there, I want to fork the
bench and try a different approach for the last 20%."

```
bench clone <source-bench> <new-bench-name>
```

This should reflink-copy the data directory and create new metadata. It's
cheap on btrfs (reflink makes it nearly instant) and it's a natural operation
in this workflow. I'd bet money this is the first feature request you get
after launch.

### Missing: `bench update` / `bench sync`

There's no way to update a bench's repos from their sources after creation.
If `main` advances in the source repo while an agent is working, the agent
is working against stale code. The merge command handles freshness at merge
time, but sometimes you want to pull in upstream changes *during* work.

```
bench sync <bench-name> [--repo <repo-name>]
```

This re-fetches from the source and rebases the bench copy. It's a
maintenance operation, not a day-one requirement, but the absence should be
noted in the spec as a known limitation or future work.

## Operational concerns

### Error messages need to be first-class

The spec says things like "error with a message naming the current bench."
That's the right instinct, but I'd go further: every error should include
the command the user should run to fix the problem.

Bad:

```
Error: VM vm-3 is already attached to bench "auth-fix"
```

Good:

```
Error: VM vm-3 is already attached to bench "auth-fix".
To detach it first, run: bench detach auth-fix
To use a different VM, run: bench attach my-feature <vm-name>
```

Vagrant does this extensively. When a Vagrant command fails, it tells you
what to do next. This is the single biggest contributor to a tool feeling
polished. It costs almost nothing to implement but transforms the user
experience.

### Logging and verbosity

The spec doesn't mention logging. Every command should support:

- Default: quiet, only essential output
- `--verbose` / `-v`: show what's happening (which systemctl commands are
  running, which files are being copied)
- `BENCH_LOG=debug` or similar: full trace logging for debugging

Terraform uses `TF_LOG` with levels (TRACE, DEBUG, INFO, WARN, ERROR). This
is essential for debugging production issues where you can't reproduce the
problem interactively.

### The `bench gc` command needs more definition

"Prune unreferenced repo cache entries" is the entire description. Questions:

- Does it do a dry-run first? (It should.)
- Does it report what it would delete and ask for confirmation?
- Can it be run while other bench operations are in progress? (Lock
  implications.)
- Does it also handle orphaned data directories (data dir exists but no
  corresponding meta file)?

`gc` commands are dangerous because they delete data. They should be
conservative by default and require `--force` or explicit confirmation to
actually delete.

### systemd dependency is implicit

The spec mentions `microvm@<vm-name>.service` but doesn't discuss failure
modes:

- What if systemd isn't available? (Container environments, WSL1, macOS
  development.)
- What if the user doesn't have permission to manage systemd units?
- What's the timeout for waiting for a VM to start/stop?

Document these assumptions. If the tool only works on a specific NixOS host
(which the spec implies -- "naomi"), say so explicitly. Don't pretend it's
portable if it isn't. Being honest about your constraints is better than
leaving them implicit for someone to discover at runtime.

## Things I'd steal from Vagrant/Terraform/Nomad

1. **Machine-readable output from day one.** Add `--format json` to every
   command that produces output (`list`, `status`, `search`, `diff`, `log`).
   You'll want to script this tool. You'll want to build dashboards. You'll
   want other tools to consume its output. JSON output that mirrors the
   human-readable output costs very little and enables everything.

2. **A `.bench` marker file.** When you're inside a bench data directory (or
   any subdirectory of it), the tool should be able to figure out which bench
   you're in, like how git finds `.git` by walking up. This enables implicit
   bench name resolution: `bench status` (no name) works if you're inside a
   bench directory. Vagrant's `.vagrant` directory serves this purpose.

3. **Timestamps on state transitions.** Record when each transition happened
   in the metadata:

   ```toml
   created = "2026-05-16T..."
   last_activated = "2026-05-16T..."
   last_deactivated = "2026-05-17T..."
   ```

   This enables questions like "which benches have been inactive for more
   than a week?" which is exactly the query you'll run before a cleanup pass.

4. **The "just make it work" principle.** When the user's intent is
   unambiguous, don't make them type extra commands. You already do this with
   implicit activation on attach. Extend it: `bench merge` on a bench with
   one repo and one workspace shouldn't require `--repo` and `--workspace`
   flags. Infer them. Only require disambiguation when there's genuine
   ambiguity. Terraform's `apply` works without arguments when there's only
   one plan. Same principle.

## Summary

This is a solid design. The core abstractions (bench as persistent workspace,
VM as ephemeral compute, symlink-based attachment) are clean and correct. The
directory layout and security boundary are well thought out. The agent
contract is the kind of thing most specs skip but that matters enormously in
practice.

The areas that need the most work:

1. **`bench merge` is too aggressive.** Don't advance branches automatically.
   Don't delete workspaces on merge. Make the default safe and require
   explicit opt-in for destructive operations.

2. **Missing dry-run / preview for destructive commands.** At minimum for
   merge and destroy.

3. **No global configuration.** The tool needs a config file for bench root,
   default VM, etc.

4. **CLI help grouping and completions.** These are table-stakes for a tool
   with this many commands.

5. **Error messages should include remediation.** Every error should tell the
   user what to do next.

6. **Machine-readable output.** `--format json` on everything, from day one.

The design shows good instincts. The willingness to have opinions (flat meta
files, no implicit detach, explicit merge strategies) is exactly right. Most
CLI tools fail by being too permissive, not too restrictive. Restrictive
defaults with explicit escape hatches is the correct pattern.

Ship it, iterate, and resist the urge to add features before users ask for
them. The only exceptions are `bench clone` and `--format json` -- you'll
need both within the first week.

---

## Updates made to DESIGN.md

Most recommendations from this review were adopted:

**CLI ergonomics:**

1. **`bench detach` accepts VM name.** Adopted. `bench detach` now supports
   `--vm <vm-name>` to detach by VM name instead of bench name.

2. **Shell completions.** Adopted. Implementation notes now specify
   `clap_complete` for generating completions (bash, zsh, fish) covering
   subcommands, flags, and dynamic values (bench names, VM names, repo names).

3. **`--repo` flag syntax.** Option C was adopted: keep the colon syntax,
   parse from the right, document the parsing rules explicitly, reject
   ambiguous inputs with clear errors.

**State management:**

4. **Lifecycle simplified.** Reduced to two states (active/shelved) rather
   than three. `bench shelve` is the single transition command. `bench attach`
   implicitly activates a shelved bench. No `activate`/`deactivate`/`archive`.

**Configuration:**

5. **Global configuration.** Adopted. `~/.config/bench/config.toml` (or
   `$XDG_CONFIG_HOME`) with `root` and `mount_dir` settings. CLI flags
   override env vars override config file override defaults. Resolution order
   is documented.

**Merge behavior:**

6. **Merge does not advance the target branch.** Adopted. The result is left
   as a ref for user inspection.

7. **Workspace not deleted on merge.** Adopted. Merge leaves the workspace
   intact.

8. **Dry-run for merge.** Adopted. `--dry-run` performs fetch and prints which
   revisions would be rebased without actually doing it.

9. **Auto-discovery when unambiguous.** Adopted. `--repo` and `--workspace`
   are only required when the bench has multiple writable repos or workspaces.
   When there is exactly one, it is used automatically.

**Operational concerns:**

10. **Error messages include remediation.** Adopted. The spec mandates
    what/why/what-to-do and includes three example error messages with
    suggested commands.

11. **Machine-readable output.** Adopted. `--format json` on all commands
    that produce output, from day one.

12. **`bench fork` (called `bench clone` in this review).** Adopted as
    `bench fork`. Reflink-copies the data directory, creates new metadata.
    Near-instant on btrfs.

13. **`bench sync` (called `bench update` in this review).** Adopted. Pulls
    upstream changes from the source repo into the bench copy via temporary
    remote and fetch. Does not auto-rebase agent workspaces.

**Not adopted:**

- **`.bench` marker file** for implicit bench name resolution when inside a
  bench directory. Not yet addressed.
- **`bench show`** for raw config dump. `bench status` includes repo
  information but does not dump the raw TOML.
- **Command help grouping.** Not explicitly specified in the design (an
  implementation detail for clap configuration).
- **Logging / verbosity levels (`BENCH_LOG`).** Not yet addressed.
