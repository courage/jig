# Design Review: Three-tool bench system

**Reviewer**: Bryan Cantrill
**Date**: 2026-05-18

---

Let me start with the thing that is genuinely good about this proposal: the
motivation is honest. The design says the monolith "couples three things that
change for different reasons," and it backs that claim up with a concrete
data-flow diagram showing that bench writes metadata, bench-index reads it, and
vm-attach manages the symlink layer. That diagram is correct. It reflects
the actual information flow that already existed in the original design. The
proposal is not inventing boundaries -- it is drawing lines where seams already
exist. That is the right instinct.

But I have serious concerns about whether the execution matches the instinct.
Splitting a monolith into three tools is easy to draw on a whiteboard and hard
to get right in practice, because every boundary you draw creates a new failure
surface at that boundary. The original design had a set of unsolved operational
problems -- I enumerated ten of them in my first review. Some of those problems
are easier to reason about with the split. Some of them are harder. And some
new problems have appeared that did not exist before. Let me walk through them.

## 1. The ownership rules are a gentleman's agreement

The design presents an ownership table (in "Shared contract"):

| Resource                           | Owner       | Others may  |
|------------------------------------|-------------|-------------|
| `meta/<bench-name>.toml`           | bench       | read        |
| `data/<bench-name>/`               | bench       | read        |
| `/var/lib/bench-mounts/<vm-name>`  | vm-attach   | read        |

And then it says: "This is a convention enforced by the tool implementations,
not by filesystem permissions."

Let me be blunt: conventions that are not enforced by mechanisms are not
conventions. They are hopes. I have been building and operating systems for
decades, and the single most reliable predictor of a production incident is a
design that says "X must not do Y" without any mechanism to prevent X from
doing Y.

Today you have three tools written presumably by the same person or team.
Great. The convention holds because the same brain enforces it in all three
codebases. Now fast-forward: someone adds a feature to vm-attach where it
needs to update a timestamp in the metadata. "It's just one field," they say.
"I'll open the TOML, update `last_active`, write it back." Now you have two
writers of the same file. The per-bench flock that bench holds during lifecycle
operations? vm-attach doesn't acquire it -- the design explicitly says
vm-attach holds only the global lock. So you have a concurrent, unlocked
write to a file that another tool believes it exclusively owns.

What I want to see: if the ownership rules matter (and they do -- the entire
failure isolation argument rests on them), then either enforce them with
filesystem permissions (bench-index and vm-attach run as a user/group that has
read-only access to `meta/`), or enforce them with a runtime check (each tool
verifies it is not about to write to a resource it does not own), or -- at
minimum -- document them as invariants that must be verified by code review and
tested by integration tests. The current design just states them and moves on,
as if stating them is sufficient. It is not.

## 2. Cross-tool failure modes: the boundary is the bug

The design's "Interaction patterns" section shows workflows like:

```
bench create my-feature --repo /path/to/repo:rw --prompt task.md
vm-attach bind my-feature vm-1
```

Clean. Simple. Two commands, two tools, shared filesystem. But let me ask the
question the design does not ask: what happens when the first command succeeds
and the second command fails?

**Scenario A**: `bench create` succeeds. The user runs `vm-attach bind`. The
global lock is acquired, the bench is validated, the VM is stopped, the symlink
is created, and then `systemctl start` fails. vm-attach removes the symlink
(good -- the design says it does this). The user now has a bench with no VM.
They can retry. This is fine.

**Scenario B**: `bench create` succeeds. The user runs `vm-attach bind`.
vm-attach acquires the global lock and then crashes -- segfault, OOM kill,
power failure, whatever. The lock is released (flock releases on process death
-- good). But what state is the system in? It depends on exactly *when* in the
bind sequence the crash happened. If it crashed after stopping the VM but
before creating the symlink, the VM is down and there is no symlink. If it
crashed after creating the symlink but before starting the VM, you have a
dangling symlink and a stopped VM. If it crashed after starting the VM --
well, actually, the VM is running and the symlink is in place, so you are
probably fine, except nobody released the lock cleanly and the metadata might
not reflect reality.

In the monolith, this was already a problem (I called it out as "the attach
sequence is not atomic" in my first review, item 2 of the REMAINING-ISSUES
file). The split does not make this problem worse, but it does not make it
better either. And importantly, the split makes *recovery* harder, because
the recovery tool (`bench doctor` or equivalent, which still does not exist in
this proposal) now has to reason about state that is spread across two
different tools' domains. The symlink is vm-attach's. The metadata is bench's.
The data directory is bench's. To figure out if the system is consistent, you
have to cross-reference all three -- and no single tool owns the full picture.

The design says: "No component needs to call another. They share a filesystem
contract, not an API." This is true. But it also means no component can
*repair* another's state. If vm-attach leaves a stale symlink, bench cannot
clean it up (it doesn't own symlinks). If bench leaves a corrupt TOML,
vm-attach will just refuse to bind (which is correct but not helpful). Who
runs the consistency check? Which binary is `bench doctor`? This is not
addressed.

**Scenario C**: The "merge and move on" workflow:

```
bench merge my-feature
vm-attach unbind my-feature
bench destroy my-feature
```

What if the user runs `bench destroy my-feature` before `vm-attach unbind`?
The design says bench checks symlinks and refuses. Good. But bench reads
symlinks in the mount directory that it does not own. What if the symlink is
stale (VM crashed, symlink exists, VM is not running)? bench sees the symlink,
concludes a VM is attached, and refuses to destroy. The user has to know to
run `vm-attach unbind` first, even though there is no VM actually running.
The error message from bench needs to be very good here: "VM vm-1 appears
attached to this bench (symlink exists at /var/lib/bench-mounts/vm-1) but the
VM is not running. Run `vm-attach unbind my-feature` to clean up the stale
attachment, then retry."

Will it say that? The design does not specify. This is a cross-tool failure
mode that produces a cross-tool error message, and it requires both tools to
be aware of each other's failure modes. The "shared contract, not shared code"
boundary makes this harder to get right, not easier.

## 3. The locking story has a new gap

In my first review, I pushed for a global lock to prevent two concurrent
`bench attach` calls from racing on the same VM. The original design adopted
this: a global lock at `<bench-root>/.lock` for attach/detach, per-bench
flock on TOML files for lifecycle operations.

The three-tool design preserves this structure but splits ownership: bench
holds per-bench locks, vm-attach holds the global lock, bench-index holds
no locks. The design claims this makes deadlocks "impossible by construction"
because the lock scopes never overlap. Let me examine that claim.

It is true that bench and vm-attach do not compete for the same lock. But
consider this scenario:

1. User runs `bench shelve my-feature`. bench acquires the per-bench lock on
   `meta/my-feature.toml`.
2. bench checks whether a VM is attached (reads symlinks). No symlink found.
   Proceeds to shelve.
3. Concurrently, user runs `vm-attach bind my-feature vm-1`. vm-attach acquires
   the global lock. Validates that my-feature exists and is active (reads
   the TOML -- which is locked by bench, but flock is advisory and vm-attach
   only reads, so it proceeds). The metadata still says `state = "active"`
   because bench hasn't written the update yet. vm-attach creates the symlink
   and starts the VM.
4. bench finishes shelving: clears ephemeral/, writes `state = "shelved"` to
   the TOML.

Now you have a VM attached to a shelved bench. The ephemeral directory has
been cleared. The VM is running. An agent might be confused by the missing
ephemeral data. More importantly, the system is in a state that the design
says should not exist: "A VM may only be attached to an active bench."

This is a real race. The per-bench lock and the global lock do not coordinate
with each other. bench's check-then-act on the symlinks ("is a VM attached?")
and vm-attach's check-then-act on the metadata ("is the bench active?") are
not protected by the same lock. The design says these lock scopes "never
overlap," and that is precisely the problem -- they *need* to overlap for the
cross-tool invariant "a VM may only be attached to an active bench" to hold.

The fix is one of:
- bench acquires the global lock before shelving (ensuring vm-attach cannot
  bind during the shelve window). But the design says only vm-attach holds
  the global lock.
- vm-attach acquires the per-bench lock before binding (ensuring bench
  cannot shelve during the bind window). But the design says only bench
  holds per-bench locks.
- Both tools acquire both locks in a consistent order. But now you have a
  two-lock protocol, which the design claims it is avoiding.

Any of these work. None of them are specified. The design's clean separation
of lock scopes is clean precisely because it is incomplete.

## 4. Metadata/reality divergence: did splitting help?

In my first review, I hammered on metadata/reality divergence -- the case
where the TOML says one thing and the symlinks say another. The original
design addressed this by removing the `vm` field from metadata entirely and
making symlinks the single source of truth for attachment. Good. That
eliminated one divergence surface.

The three-tool split preserves this, and in theory reduces divergence risk
by limiting who can write what. Only bench writes metadata. Only vm-attach
writes symlinks. Two writers, two resources, clear ownership. If the ownership
is respected (see section 1 above), divergence between metadata and symlinks
is impossible because they are written by different tools with non-overlapping
scopes.

But the split introduces a *new* divergence surface: **between the three
tools' understanding of the shared contract**. The design says the directory
layout and metadata format are "unchanged" from the original. But what
enforces this? If bench adds a new field to the TOML (say,
`last_synced = "2026-05-18T..."`), bench-index needs to know about it to
display it, and vm-attach needs to know it does not affect validation. The
`schema = 1` versioning helps, but schema versioning across three independent
binaries means you have a compatibility matrix: bench v1.2 with bench-index
v1.1 with vm-attach v1.0. Does bench-index v1.1 understand the new field
bench v1.2 writes? Does vm-attach v1.0 reject the TOML because it has an
unknown field?

The design says: "When the tool reads a TOML file with a schema version higher
than it supports, it errors." But this is one sentence inherited from the
original design, when there was one tool and one binary. With three tools,
the schema versioning story needs to be more explicit. If I upgrade bench to
v2 (which writes `schema = 2` metadata), do I need to simultaneously upgrade
bench-index and vm-attach? Can I upgrade them independently? What is the
compatibility policy? The design does not say.

This is not hypothetical. This is the normal operational reality of a
multi-binary system. And the "single binary with subcommand routing" open
question (item 2 at the end of the design) is actually the answer: if all
three tools are compiled into one binary dispatched by argv[0], you get
independent logical separation with guaranteed schema compatibility. The
design mentions this as an alternative but does not commit to it. I would
commit to it.

## 5. Observability is now triply fragmented

In my first review, I complained that there was no structured logging. That
concern is listed as item 7 in REMAINING-ISSUES and is still unresolved.
The three-tool split makes this worse, not better.

With one tool, the logging story is simple: one binary, one log. With three
tools, you have three sources of operational events:

- bench logs lifecycle operations (create, destroy, merge, sync, shelve,
  activate, fork)
- vm-attach logs bind/unbind operations (symlink create/remove, systemctl
  start/stop)
- bench-index logs... nothing (it is read-only, but even read operations
  can fail in interesting ways)

To reconstruct "what happened to my-feature between midnight and 6 AM," you
now need to consult multiple logs from multiple tools. If the tools log to
different files (likely -- they are different binaries), you need to merge
and correlate them by timestamp. This is exactly the operational misery that
tools like systemd-journald were designed to solve, and the design should say:
all three tools log to journald (or syslog, or a shared structured log file)
with a common schema that includes a bench name field so you can filter across
all tools for a single bench's history.

Without this, the question "why is my-feature attached to vm-1 but the VM is
not running?" requires running `vm-attach unbind` to see what happens, reading
journal logs for `microvm@vm-1.service`, and possibly reading bench's logs for
shelve/activate operations. Three different places to look. This is not
theoretical -- this is the 2 AM scenario, and it is worse with three tools
than with one.

The design should specify:
- A common log format (JSON structured logging to stderr or journald)
- A common correlation field (bench name + operation ID or timestamp)
- That all state-mutating operations are logged with before/after state
- That errors include the same what/why/what-to-do structure as CLI error
  messages

bench-index, despite being read-only, should also log errors. If it cannot
parse a TOML file, that is valuable diagnostic information -- it means the
file may be corrupt. If it finds a symlink pointing at a nonexistent
directory, that is evidence of a failed destroy. These are signals, and they
should be captured.

## 6. bench-index: premature abstraction or genuine value?

Let me be direct about this: I am not convinced bench-index justifies its
existence as a separate tool.

The design argues four benefits: no lock contention, independent evolution,
different deployment profile, and safety. Let me examine each.

**No lock contention.** The design says "Read-only operations never compete
with lifecycle operations for locks." This is true. But was lock contention
actually a problem? In the monolith, `bench list` and `bench status` would
just... not acquire locks. They are read-only operations. You do not need a
separate binary to avoid taking locks. You need read-only code paths in your
existing binary. The flock on TOML files is advisory and only acquired by
write operations. Reads proceed without locking in both designs.

The design even acknowledges this implicitly: under bench-index's "Locking"
section, it says "bench-index is read-only. It reads metadata files and jj
repos without holding any locks." But there is nothing preventing the
monolith's `bench list` from doing the same thing. The lock avoidance is a
property of the operation, not the binary.

**Independent evolution.** The design imagines "full-text search across bench
artifacts, structured indexing of jj history, change summarization, or a watch
mode." These are real features that someone might want. But they do not exist
today, and the design is not proposing them. This is speculative justification.
You can always split a tool later when the need arises. Splitting now because
you *might* want a daemon mode someday is premature. If you are wrong about
the future feature set, you have paid the complexity cost of a separate tool
for nothing.

**Different deployment profile.** "bench-index could run as a long-lived
daemon." Could. Does not. The design specifies a CLI tool with two
subcommands. A CLI tool with two subcommands does not need its own binary.

**Safety.** "A tool that cannot write cannot corrupt." This is the strongest
argument. But it is an argument for code organization (separating read paths
from write paths in your implementation), not for a separate binary. You can
get the same safety guarantee with a module boundary and code review. The
separate binary buys you *process* isolation, which matters in a multi-tenant
system where you do not trust all the components. But these are three tools
written by the same team for the same operator. Process isolation between
trusted components is defense in depth, not a primary safety mechanism.

Here is what I think actually happened: the design started from the principle
"separate things that change for different reasons" and applied it one level
too deep. bench and vm-attach are genuinely different concerns with different
dependencies (jj/git vs. systemd), different privilege requirements (user
vs. possibly root), and different failure domains. That split carries its
weight. But bench-index is just "the read half of bench." It has the same
dependencies as bench (reads the same TOML, runs the same `jj log`). It does
not need different privileges. Its failure modes are a subset of bench's
failure modes. Splitting it out creates a third binary, a third set of logs,
a third entry in the compatibility matrix, and a third thing to install,
version, and upgrade -- for two subcommands that could be part of bench with
zero loss of safety or clarity.

My recommendation: keep bench-index's functionality in the bench tool as
`bench list` and `bench status`. If you later need a daemon or indexer, split
it then. The split from one tool to two (bench + vm-attach) is enough to
capture the real benefits of separation. Going to three is over-engineering.

## 7. The `bench activate` question

The design presents two options for what happens when you try to bind a VM to
a shelved bench:

- **Option A**: vm-attach refuses, user must run `bench activate` first.
- **Option B**: vm-attach shells out to `bench activate` before binding.

The design recommends Option A. I agree, but not for the reason given.

The design says Option A is "cleaner" because vm-attach never touches
metadata. That is a code-purity argument. Here is the operational argument:

**Option A makes the operator's intent explicit.** When you run `bench
activate my-feature` followed by `vm-attach bind my-feature vm-1`, you are
saying "I know this bench is shelved, I want it active, and then I want a VM."
Two commands, two intentions, both explicit. When vm-attach implicitly
activates, the operator may not realize the bench was shelved. They might not
know that ephemeral/ was cleared. They might not know that the bench's
`last_active` timestamp was updated. Implicit state transitions hide
information from the operator, and hiding information from the operator is
how you get 2 AM incidents.

The error message the design proposes is exactly right:

```
Error: Bench "my-feature" is shelved.
To activate it first, run: bench activate my-feature
```

This is the "what happened / why / what to do about it" pattern. It is
actionable, it is clear, and it teaches the operator about the system's
state model. Good.

But I want to push further: the error message should also say *when* the
bench was shelved and *why* that matters:

```
Error: Bench "my-feature" is shelved (since 2026-05-15T14:30:00Z).
Shelved benches have had ephemeral/ cleared.
To activate it first, run: bench activate my-feature
```

The "since when" is important because it helps the operator decide whether
to activate or destroy. A bench shelved yesterday is probably worth
reactivating. A bench shelved three weeks ago might be stale and should be
destroyed instead. Give the operator the information they need to make that
decision.

## 8. The "bench does not start or stop VMs" boundary

The design says: "bench does not start or stop VMs. The `bench shelve` and
`bench destroy` commands check for VM attachment (by reading symlinks in the
mount directory) and refuse to operate on an attached bench."

This is the right boundary for shelve and destroy. But what about `bench
merge` and `bench sync`?

`bench sync` is explicitly described as "safe to run while a VM is attached."
The original design says: "The agent sees the new commits on its next jj
operation." This is fine -- sync adds commits to the backing repo, which is
observable through virtiofs.

But `bench merge` operates on the *source* repo, not the bench repo. It
reads from the bench repo (fetching workspace revisions) and writes to the
source repo (rebasing). The bench repo is being served by virtiofsd to a
running VM. What happens if an agent is writing to the bench repo at the
exact moment `bench merge` is reading from it?

In the monolith, this question was already present. In the split, it
becomes: what happens when bench (the lifecycle tool) is reading from a
directory that vm-attach has bound to a VM? bench has no visibility into
whether a VM is running or what an agent is doing. It reads the bench repo
as a directory on disk, which it is. But that directory is simultaneously
being served by virtiofsd, and an agent might be in the middle of a `jj
commit`.

I think this is actually fine -- git and jj are designed for concurrent
access, and the bench repo on the host is just a directory. But the design
should explicitly state that `bench merge` is safe to run while a VM is
attached, just as it does for `bench sync`. Currently, there is no statement
either way about merge. The user should not have to guess.

## 9. The single-binary question deserves a strong answer

Open question 2 in the design asks: "Single binary with subcommand routing?"
and describes the busybox-style argv[0] dispatch or a top-level subcommand
approach.

This is not an open question. It has a clear answer: **build a single binary.**

Every argument for the three-tool split is about logical separation, not
physical separation. You want independent failure reasoning, clear ownership,
minimal privilege surfaces. All of these are achievable with module boundaries
inside a single binary. And a single binary solves several problems that three
binaries create:

- **Schema compatibility**: guaranteed. One binary, one TOML parser, one
  schema version check.
- **Versioning**: one version number to track, one binary to upgrade.
- **Installation**: one artifact to distribute, one thing to put in PATH.
- **Logging**: one binary can trivially share a log configuration, a
  correlation context, and a structured output format.
- **Testing**: integration tests that exercise cross-tool workflows do not
  need to spawn separate processes.

The logical separation is preserved: `bench create` calls into the lifecycle
module, `bench list` calls into the index module, `vm-attach bind` calls into
the vm module. Each module owns its resources. The ownership table still
applies. The lock scopes are still separated. The code is still organized
along the boundaries the design draws.

But the operational story is dramatically simpler. One binary to install.
One binary to upgrade. One binary to debug. One `--version` to check. One
log stream to read.

If you want the privilege separation (vm-attach might need elevated
privileges for systemctl), you can achieve that with a single binary that
conditionally drops or acquires privileges based on the subcommand. Or you
can have a tiny setuid wrapper that execs the main binary with the right
capabilities. This is a solved problem and does not require separate binaries.

## 10. What the split gets right

I have spent nine sections criticizing, so let me be explicit about what this
proposal does well.

**The data-flow diagram is correct.** bench writes, bench-index reads,
vm-attach manages the bridge. This is the real architecture regardless of
how many binaries you ship.

**The ownership table is the right artifact.** Even if it is not enforced
mechanically, identifying who owns which resource is essential. The original
design was implicit about this. The three-tool design makes it explicit. Keep
this table even if you build a single binary.

**Option A for shelved bench activation is correct.** Explicit state
transitions are always better than implicit ones in operational tooling.

**The "what each tool does NOT do" sections are valuable.** Documenting
negative space -- what a component *will not* do -- is one of the most
underrated practices in system design. These sections should be preserved
regardless of how many binaries there are.

**The privilege separation is genuine.** vm-attach interacts with systemd.
bench does not. This is a real difference in the security and operational
profile. Whether it justifies a separate binary depends on your deployment
constraints, but identifying it is valuable.

**The motivation section is honest.** It cites specific reviewer feedback
and maps it to the split. It does not invent post-hoc justifications. The
"why split" and "why these three" sections are the kind of clear thinking
that makes a design reviewable.

## Summary

The three-tool proposal correctly identifies the data-flow boundaries in the
original design and uses them to define ownership. This is good systems
thinking. But it underestimates the operational cost of the boundaries it
draws.

The specific issues:

1. **Ownership rules are unenforced.** Convention without mechanism is hope.
   Enforce with permissions, runtime checks, or rigorous testing.

2. **Cross-tool failure recovery has no owner.** When vm-attach leaves a stale
   symlink and bench refuses to destroy because it sees the symlink, who
   repairs the system? `bench doctor` is still unspecified and now needs to
   span all three tools' domains.

3. **The locking model has a race.** bench's per-bench lock and vm-attach's
   global lock do not coordinate, allowing a bench to be shelved while a VM
   is being bound to it. The "lock scopes never overlap" property is a bug,
   not a feature.

4. **Schema versioning across three binaries is unspecified.** Three
   independently deployed tools reading the same TOML format need an explicit
   compatibility policy.

5. **Observability is worse.** Three binaries, three log streams, no common
   schema, no correlation mechanism. The already-missing structured logging
   is now three times harder to retrofit.

6. **bench-index does not carry its weight.** It is the read half of bench,
   with the same dependencies, the same data access, and no need for different
   privileges. Split it out when you actually need a daemon or indexer, not
   before.

7. **Build a single binary.** The logical separation is good. The physical
   separation is premature. One binary with module boundaries gives you all
   the architectural clarity with none of the operational overhead. The
   busybox-style dispatch in open question 2 is the answer to the question
   the whole design is asking.

My concrete recommendations:

- **Ship one binary** with three logical modules and the ownership table from
  this proposal. Use subcommand groups: `bench create`, `bench list`,
  `bench vm bind`, or similar.
- **Keep the ownership rules** as module-level invariants, enforced by code
  review and integration tests. Document them as the design does today.
- **Fix the locking race** by having the lifecycle module acquire the global
  lock before shelving (or any operation that would make a bench invalid for
  VM attachment). This is trivial in a single binary.
- **Add `bench doctor`** that checks all three domains: metadata consistency,
  data directory existence, symlink validity, systemd unit state. This is
  dramatically easier in a single binary.
- **Add structured logging** with a common schema across all operations.
  Trivial in a single binary, hard across three.
- **Keep the `bench activate` explicit activation** (Option A). This is
  correct regardless of how many binaries you ship.
- **Specify that `bench merge` is safe while a VM is attached**, matching the
  existing statement for `bench sync`.

The architecture in this proposal is right. The separation into lifecycle,
inspection, and VM management is the correct decomposition. But architecture
and deployment are different decisions, and the right architecture here does
not require three binaries. One binary, three modules, clear ownership. That
gives you the clarity of this design with the operability of a single tool.
Do not pay the multi-binary tax until you have a reason that cannot be solved
by module boundaries. You do not have that reason today.

---

## Comparison with first review

For reference: which of my original ten priority items does this proposal
affect?

1. **Per-VM lock / global lock.** The split assigns the global lock to
   vm-attach. But introduces a new race between per-bench locks and the
   global lock (section 3 above). Net: slightly worse.

2. **Symlink verification.** Unchanged. The symlink-as-source-of-truth model
   from the original revision is preserved. Net: neutral.

3. **Structured logging.** Still unresolved, and now harder because there are
   three binaries to instrument. Net: worse.

4. **Explicit systemd error handling.** Still unresolved. Now isolated to
   vm-attach, which is good for code organization but does not change the
   operational requirements. Net: neutral (good isolation, same gaps).

5. **`bench doctor`.** Still unresolved. Now harder because it must span
   three tools' domains. Net: worse.

6. **Machine-readable output.** Preserved. All three tools support
   `--format json`. Net: neutral.

7. **Atomic TOML writes.** The bench-index section mentions "TOML writes are
   atomic via write-to-temp + rename" in passing, which is the first time this
   is specified. Net: slightly better (finally stated, even if only in the
   bench-index rationale).

8. **Source repo locking during merge.** Unchanged. Still unresolved. Net:
   neutral.

9. **Unmerged work warnings.** Unchanged. The `bench destroy` behavior is
   preserved. Net: neutral.

10. **Activity timestamps.** Unchanged. The metadata format is preserved. Net:
    neutral.

Score: one item slightly better (7), two items slightly worse (1, 3), one
item worse (5), six items neutral. The split does not solve my open concerns,
and it makes two of them harder. This is not a reason to reject the split's
*architecture*, but it is a strong reason to reject three separate binaries
as the deployment model.
