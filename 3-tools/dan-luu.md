# Review of the three-tool bench split

*A design review in the style of Dan Luu*

---

I have been reading the proposal to split the monolithic `bench` CLI into three
separate tools: `bench` (lifecycle), `bench-index` (content inspection), and
`vm-attach` (VM binding). The argument is that these concerns "have different
failure modes, different operational cadences, and different dependencies," and
therefore splitting them "simplifies each tool, makes the system easier to
reason about, and enables independent development and deployment of each
component."

This is a familiar argument. I have seen it made well and I have seen it made
poorly. The question is not whether the concerns are logically separable -- they
clearly are -- but whether separating them into distinct tools at this stage of
the project produces concrete operational benefits that outweigh the costs of
the split. After reading the proposal carefully, I think the answer is: mostly
no, with one exception. Let me explain.

## The decomposition is premature

The strongest signal that a decomposition is premature is when the design
document spends more space justifying the split than specifying new behavior.
This proposal is roughly 476 lines. The "Motivation" section, "Why split?",
"Why these three specifically?", "Why a separate tool?" for bench-index, "Why
separate?" for vm-attach, and the "Requirements traceability" section together
consume a large fraction of that space. The actual behavioral changes are
minimal: the commands do the same things they did before, the directory layout
is unchanged, the metadata format is unchanged, the locking strategy is mostly
unchanged.

Compare this to decompositions that have worked well in practice. When HashiCorp
split Terraform's provider logic into separate provider plugins (circa 0.10),
the split was driven by a concrete scaling problem: the main Terraform binary
was growing unboundedly as providers were added, and providers needed to release
on independent cadences because cloud APIs change weekly. The decomposition
solved a real, measured problem. When git was originally implemented as a
collection of separate shell scripts and C programs (git-commit, git-log,
git-diff, etc.), the decomposition reflected the Unix philosophy, but critically,
those tools composed through pipes and exit codes in ways that users actually
exploited. People wrote shell scripts that called `git log --format` and piped
the output to `awk`.

The bench three-tool proposal does not identify a concrete problem the
decomposition solves. The "Why split?" section argues that lifecycle operations
are "infrequent, heavy, and filesystem-intensive" while content inspection is
"frequent, read-only, and latency-sensitive." But there is no measurement or
even estimate of how frequent these operations are. If you are running
`bench-index list` once a minute, maybe separating it matters. If you are
running it once every ten minutes -- which seems more likely for a system with
a handful of VMs and a few dozen benches -- the fact that it is in the same
binary as `bench create` is irrelevant.

The proposal also argues that splitting isolates failure domains. The
"Requirements traceability" table says a "Bug in merge code" in the monolith
"Could affect attach/list" but in the split is "Isolated to bench tool." This
is technically true but practically misleading. A bug in merge code in the
monolith could only affect attach/list if it corrupts shared state (the
metadata files or the directory layout). The split does not change this: all
three tools read the same metadata files and directory layout. If `bench merge`
has a bug that leaves a stale temporary remote in the bench copy's git config,
`bench-index status` will still report that repo's state, potentially confusingly.
If `bench create` has a bug that writes malformed TOML, `vm-attach bind` will
still fail trying to parse it. The failure domains are defined by the data
contract, not by the process boundary.

The one area where the split has a clear operational benefit is the privilege
boundary for vm-attach. Only vm-attach needs to call `systemctl` and write to
`/var/lib/bench-mounts/`. If the system requires elevated privileges for these
operations, it is genuinely useful to isolate them in a single, small binary
that can be audited and potentially setuid or polkit-gated. This is a real
benefit. But it could also be achieved with a single binary that drops
privileges after argument parsing, or with a helper binary that only does the
systemd/symlink part (similar to how `docker` uses `dockerd` for the privileged
parts). You do not need to decompose the entire tool to get privilege isolation
for one operation.

## The filesystem contract is not a stable interface

The proposal presents the directory layout and metadata format as a "shared
contract" through which the three tools interact. This is the load-bearing
assumption of the entire design. The "Ownership rules" table says bench owns
`meta/<bench-name>.toml` and vm-attach may read it, bench-index may read both
metadata and data, and so on.

But this contract is under-specified in ways that will cause problems.

First, the contract is not versioned independently of the tools. The metadata
has `schema = 1`, which is good. But the directory layout has no version. If a
future version of `bench` adds a new subdirectory under `data/<bench-name>/`
(say, `logs/` for structured operation logs, which was flagged as missing in
earlier reviews), bench-index needs to know about it to report status accurately.
If bench-index is deployed at version 1.3 and bench is at version 1.5 and added
the `logs/` directory, bench-index will not report log data. This is not a
correctness problem, but it is a user confusion problem: the user sees `logs/`
in the filesystem and wonders why `bench-index status` does not show it.

This is the fundamental problem with "filesystem as API" -- the filesystem is
always more expressive than any schema you define over it. Any tool can create
any file anywhere. The contract says "bench-index must not write to any file"
but this is enforced by convention, not by the operating system. The spec
acknowledges this: "This is a convention enforced by the tool implementations,
not by filesystem permissions." Every system that relies on convention-based
access control eventually has an incident where the convention is violated,
either by a bug or by a user running a manual command. The proposal from my
earlier review about using filesystem permissions (bind-mounting readonly
directories as actual read-only mounts) applies here too: if the ownership
rules matter, enforce them. If they do not matter enough to enforce, do not
build an architecture around them.

Second, the contract does not specify filesystem-level atomicity guarantees.
The proposal says TOML writes are "atomic via write-to-temp + rename" in the
bench-index section (under "Locking"), which is good. But it does not say this
anywhere in the bench tool's specification. Is this a requirement on bench, or
an assumption by bench-index? If bench switches to in-place TOML writes in a
future version (maybe for performance, maybe by accident), bench-index's "no
locking needed" assumption breaks and it starts reading partial TOML files.
The contract should specify the atomicity of metadata writes as a property of
the interface, not as an implementation detail that one tool happens to rely on.

Third, the symlink in `/var/lib/bench-mounts/` is the sole source of truth for
VM attachment, and both bench and bench-index read it. But the proposal does not
specify what constitutes a "valid" symlink. Is a symlink that points to a
nonexistent directory valid? (It could be -- the bench might be mid-destroy.)
Is a symlink that points to a directory outside `<bench-root>/data/` valid?
(Probably not, but is this checked?) When bench reads symlinks "to check
attachment status" before shelve/destroy, does it resolve the symlink and verify
the target, or just check existence? When bench-index reads symlinks to report
VM attachment in `list`, does it check whether the VM's systemd unit is actually
running, or just report the symlink? The original design had `bench status`
detecting staleness by checking the systemd unit. In the split, does
bench-index take on this responsibility? It would need to call `systemctl`,
which is a dependency the proposal does not list for bench-index (the
dependencies section lists only `jj` and filesystem read access).

## Hidden coupling points

The proposal claims "No component needs to call another. They share a filesystem
contract, not an API." But the interaction patterns reveal several coupling
points that are not acknowledged.

**The merge-then-unbind ordering.** The "Merge and move on" workflow shows:

```
bench merge my-feature
vm-attach unbind my-feature
bench destroy my-feature
```

These must happen in this order. If you unbind before merge, the merge still
works (it operates on host-side files). If you destroy before unbind, destroy
refuses because a VM is attached. If you destroy before merge, the data is gone.
None of this ordering is enforced by the tools. A user who runs `bench destroy
my-feature --force` before `vm-attach unbind` will destroy the bench's data
directory while the VM is still serving it via virtiofs. The symlink in
`/var/lib/bench-mounts/` now points at a nonexistent directory. The VM's
virtiofsd will likely crash or serve I/O errors to the guest. `vm-attach unbind`
will then fail or partially succeed (removing the dangling symlink but failing
to stop a crashed VM).

The monolith could enforce ordering by having `bench destroy` stop the VM
before deleting files. With the split, bench does not manage VMs and cannot do
this. It can check whether a symlink exists and refuse to proceed, which it
does -- but only without `--force`. The `--force` flag now has a more dangerous
meaning than it did in the monolith: it used to mean "destroy despite unmerged
work," but now it also potentially means "destroy while a VM is still attached,
leaving a dangling mount." The spec should clarify whether `--force` overrides
the VM attachment check, or only the unmerged work check.

**The shelve-vs-active coupling.** The "Lifecycle state transitions" section
discusses the case where vm-attach encounters a shelved bench. It recommends
Option A: vm-attach refuses, the user runs `bench activate`, then re-runs
`vm-attach bind`. But this means vm-attach's behavior depends on bench metadata
state, which is owned by a different tool. If the user runs `bench activate`
and then `vm-attach bind` in rapid succession, there is a window where another
process could shelve the bench between the two commands. vm-attach reads the
metadata, sees "active," proceeds with the bind -- and now the bench is bound
but in a state that could be stale if shelve was concurrent.

This is a TOCTOU (time-of-check-to-time-of-use) issue. It exists because the
check (read metadata to verify state) and the use (create symlink to bind VM)
are in different tools that hold different locks. vm-attach holds the global
lock; bench holds the per-bench lock for shelve. These locks do not overlap, so
they cannot prevent this race. The proposal says "These lock scopes never
overlap, making deadlocks impossible by construction." This is true --
deadlocks are impossible -- but the flip side is that mutual exclusion across
the two lock scopes is *also* impossible. No deadlocks, but also no
coordination.

In the monolith, `bench attach` can acquire the per-bench lock *and* the global
lock, ensuring that no state transition happens during the attach sequence. In
the split, this is structurally impossible without introducing a coordination
mechanism (which re-introduces coupling).

How bad is this in practice? Probably not very -- the window is small and the
scenario requires concurrent operations on the same bench from different users,
which is unlikely with a handful of benches. But the proposal claims
correctness benefits from the split, and this is a case where the split makes
correctness strictly harder to achieve.

**bench reads vm-attach's mount directory.** The proposal says bench "reads
symlinks in the mount directory" to check whether a VM is attached before
shelve/destroy. This means bench depends on vm-attach's data (the symlinks) and
must understand their format (symlink target is
`<bench-root>/data/<bench-name>/`). If vm-attach changes the symlink format --
say, to include version information in the target path, or to use a different
directory structure -- bench's symlink-reading code breaks. This is a coupling
that the "Ownership rules" table does not capture. The table says vm-attach
owns the symlinks and others may "read," but it does not specify the semantic
contract of what symlinks contain and how they should be interpreted.

## The locking story is not simpler, just redistributed

The proposal argues that the split clarifies locking: "Per-bench in bench,
global in vm-attach, none in bench-index." This sounds cleaner than the
monolith's "per-bench + global, mixed." But let me trace through the actual
locking requirements.

In the monolith, `bench attach` acquires the global lock, validates metadata,
updates the symlink, starts the VM, and releases the lock. The global lock
serializes all attach/detach operations. The per-bench lock serializes lifecycle
transitions. If both are needed (e.g., implicit activation during attach), the
monolith acquires both locks in a defined order. This is straightforward: one
code path, one lock ordering, one place to audit.

In the split, vm-attach holds the global lock during bind/unbind. bench holds
the per-bench lock during lifecycle operations. But vm-attach *also* reads
metadata (to validate bench state), and bench *also* reads symlinks (to check
VM attachment). Neither tool holds the other's lock when reading the other's
data. This means both tools are making decisions based on potentially stale
reads of the other tool's state.

Concretely: `vm-attach bind` reads the metadata to check that the bench is
active. It does this without holding the per-bench lock (because vm-attach
does not know about per-bench locks). At the same time, `bench shelve` might
be running, holding the per-bench lock, and writing `state = "shelved"` to the
metadata. vm-attach reads `state = "active"` (before the shelve write is
flushed), proceeds with the bind, and now a shelved bench has a VM attached.
The invariant "only active benches can have VMs" is violated.

Is this likely? No. Is it possible? Yes. Could it happen in production? With
enough users and enough benches, eventually. The monolith prevents it
structurally. The split prevents it probabilistically (the window is small).
The proposal should at least acknowledge this as a known limitation.

The proposal could fix this by having vm-attach acquire the per-bench lock
before reading metadata. But then vm-attach needs to know about per-bench
locking, which means it needs to know about bench's locking protocol, which is
precisely the coupling the split was supposed to eliminate. Alternatively, bench
could acquire the global lock during shelve (to prevent concurrent VM
attachment), but then bench needs to know about vm-attach's locking protocol.
Either way, the lock scopes are not truly independent -- they interact through
shared state, and pretending they do not interact creates subtle races.

## bench-index being "read-only" is less useful than it sounds

The proposal makes a strong claim about bench-index: "A tool that cannot write
cannot corrupt." This is true and appealing. But in my experience, read-only
inspection tools have two problems that the proposal does not address.

First, "read-only" at the filesystem level does not mean "side-effect free." The
proposal says bench-index runs `jj log` against each writable repo. `jj log`
can trigger a working-copy snapshot if the working copy has changed since the
last snapshot. On a colocated jj repo, this snapshot involves writing to the
`.jj/` directory inside the repo. So bench-index, which "never modifies bench
state," actually does modify bench state -- through `jj`. Specifically, it
modifies the operation log and potentially the working-copy state of repos in
`data/<bench-name>/repos/writable/`. This is not a bug in bench-index; it is
inherent in how jj works. But it means the "read-only" guarantee is softer
than the proposal implies.

I flagged in my original review that reading jj state from the host while
agents write to it from inside the VM via virtiofs is untested territory. The
proposal does not address this. If bench-index triggers a working-copy snapshot
from the host side while an agent is writing to the same working copy from the
guest side, the two snapshots race. jj's operation log provides
last-write-wins semantics, but "last write" across a virtiofs boundary may not
be what you expect. This is not a bench-index-specific problem -- it exists in
the monolith too when `bench status` runs `jj` commands -- but the proposal's
emphasis on bench-index being "safe because read-only" obscures this risk.

Second, pure read-only inspection tools often need to become read-write to be
useful. The proposal lists potential future features: "full-text search across
bench artifacts, structured indexing of jj history, change summarization, or a
watch mode." Full-text search requires an index. Structured indexing requires a
database or at least a cache file. A watch mode with a daemon requires a PID
file and a socket. All of these involve writing state. Once bench-index starts
writing its own state (an index, a cache, a daemon socket), the "cannot
corrupt" guarantee weakens. You now have three tools writing to the filesystem,
not two.

The proposal acknowledges this as an open question ("Should the design
anticipate a daemon mode?") but does not resolve it. If bench-index is destined
to become a stateful daemon, the "read-only" framing is misleading today and
will be outright wrong tomorrow. If it will remain a simple CLI tool, the
features listed (full-text search, structured indexing) are unlikely to be
practical.

The comparison to other systems is instructive here. `git status` is read-only
in spirit but has side effects (refreshing the index, writing
`.git/index.lock`). `docker ps` is read-only but requires a connection to
dockerd, which is a stateful daemon. The "read-only tool" pattern tends to
converge on "mostly-read-only tool with some caching state" within a few
versions. Designing bench-index as a separate binary on the assumption that it
will remain pure is optimizing for a property that is unlikely to hold.

## The busybox question

The proposal's open question 2 asks whether the three tools should be a single
binary dispatching on `argv[0]` (busybox-style) or three separate binaries.
This question reveals something about the split: if it is natural to ask
"should these be the same binary?", the decomposition might not be buying much.

The busybox pattern works when tools are genuinely independent and share only a
runtime (libc, Rust stdlib). It works less well when tools share domain logic.
In this case, all three tools need to parse `config.toml`, parse
`meta/<bench-name>.toml`, resolve the bench root directory, scan symlinks in
the mount directory, and interpret the directory layout. This shared code is not
trivial -- the TOML parsing alone has schema versioning, optional field
handling, and path resolution logic. In a multi-binary design, this code is
duplicated across three binaries (or shared via a library crate, which means
the three tools are not truly independent -- they share a core library and must
be version-compatible with each other).

The Terraform comparison is relevant again. Terraform providers are separate
binaries, but they communicate through a well-defined gRPC protocol with
versioned schemas. The protocol is the interface, not the filesystem. Each
provider can be written in any language and evolved independently. The bench
three-tool split does not have this kind of clean interface. The interface is
"the filesystem," which is infinitely flexible and therefore infinitely
under-specified.

Git is the other obvious comparison. Early git was dozens of separate
executables (git-commit, git-log, git-push, etc.), and it worked because they
communicated through well-defined on-disk formats (packfiles, loose objects,
refs) and stdout/stdin pipes. Over time, git consolidated into a single binary
with subcommands, partly for performance (reducing fork/exec overhead) and
partly because the tools were not truly independent -- they shared enough
plumbing (object store access, config parsing, ref resolution) that maintaining
separate binaries was more work than maintaining one binary with modules. The
bench tools are at the "shared plumbing" end of this spectrum: they all parse
the same config, the same metadata, and the same directory layout. A module
boundary within a single binary would give you the logical separation without
the deployment and versioning overhead.

## Option A vs. Option B for activate

The proposal recommends Option A: vm-attach refuses to bind to a shelved bench,
and the user must explicitly run `bench activate` first.

I think Option A is correct, but not for the reason the proposal gives. The
proposal says Option A is "cleaner (vm-attach never touches metadata)." Cleanliness
is a developer virtue, not a user virtue. Users do not care about metadata
ownership; they care about getting their work done with minimal friction.

The real argument for Option A is error visibility. In Option B, if vm-attach
calls `bench activate` and the activation fails (corrupt metadata, disk full,
permission error), the error appears in the context of a `vm-attach bind`
command. The user sees "vm-attach: failed to activate bench: permission denied"
and has to figure out that the failure is in bench, not vm-attach. Debugging
requires understanding the internal call chain. In Option A, the activation
failure appears in the context of `bench activate`, which is the tool that
owns that operation. The user sees "bench: failed to activate: permission
denied" and knows exactly where to look. This is the same reason that shell
pipelines are easier to debug than nested function calls: each stage fails
independently with its own error.

But Option A has a cost the proposal does not acknowledge: it breaks
scriptability. A script that does `bench attach $name $vm` in the monolith
works regardless of bench state. A script using the split tools needs:

```bash
state=$(bench-index status "$name" --format json | jq -r .state)
if [ "$state" = "shelved" ]; then
  bench activate "$name"
fi
vm-attach bind "$name" "$vm"
```

This is four lines and a dependency on bench-index where before there was one
line. The proposal does not discuss the scripting/automation use case, but for a
tool that manages infrastructure for coding agents, automation is presumably a
primary use case. Every additional step in a workflow is a place where a script
can fail, and the three-tool split multiplies the steps.

The counter-argument is "write a wrapper function," but if users need wrapper
functions to compose the tools, the decomposition is creating work that the
monolith did not require.

## Cross-boundary failure modes

The proposal's failure isolation table in "Requirements traceability" focuses on
bugs. Let me focus on failures -- things that go wrong at runtime.

**Partial failure during a multi-tool workflow.** Consider the "Merge and move
on" workflow:

```
bench merge my-feature        # succeeds
vm-attach unbind my-feature   # fails: systemctl stop times out
bench destroy my-feature      # never runs
```

Now the bench is merged but the VM is still attached (or in a degraded state).
The user needs to diagnose why unbind failed, fix the VM, then retry. In the
monolith, this could be a single `bench cleanup my-feature` command that handles
all three steps with appropriate error recovery. In the split, the user must
orchestrate recovery across two tools.

This is not a hypothetical. systemd unit stop timeouts are common. The
REMAINING-ISSUES.md file lists this as Priority 2, item 4: "stop timeouts
(virtiofsd can hang on outstanding I/O), units stuck in `deactivating` or
`failed` states." When this happens in the split, the user is left with a
half-completed workflow and must understand which tool owns which recovery step.

**Inconsistent reads across tools.** The proposal says bench-index reads
metadata and symlinks to produce a consistent status report. But metadata is
owned by bench and symlinks are owned by vm-attach. If bench-index reads the
metadata file (state = "active") and then reads symlinks (no symlink found),
it reports "active, no VM attached." But between those two reads, vm-attach
might have created a symlink. The report is now inconsistent -- a moment-in-time
snapshot that never actually existed. This is the classic problem with
non-atomic reads across multiple data sources.

In practice, this is probably fine -- the user re-runs the command and gets a
consistent view. But the proposal claims bench-index "tolerates concurrent
modifications by the bench tool gracefully" without acknowledging that it
can produce views of state that never existed as a coherent snapshot. This is
a different (weaker) guarantee than what a monolith with a single lock could
provide.

**Configuration drift.** All three tools read `~/.config/bench/config.toml`.
What happens if the user changes `root` in the config between running bench
and running vm-attach? bench creates a bench under `/home/user/benches-new/`.
vm-attach reads the old config (because it was invoked from a script that cached
the config, or because the user updated the config then rolled it back) and
looks for the bench under `/home/user/benches/`. The bench does not exist.

This is the price of sharing configuration via a file rather than via flags or
environment variables that are set once per session. The monolith reads the
config once at startup. Three separate invocations read it three separate times.
Any change between invocations produces inconsistency.

## What the proposal gets right

The privilege separation argument for vm-attach is real. Isolating systemctl
and symlink management in a separate tool with a minimal attack surface is
sound engineering. If I were implementing this system, I would probably make
vm-attach a separate binary for this reason alone, and keep everything else in
the main bench binary.

The identification of bench-index as conceptually read-only is useful, even if
the implementation is not perfectly read-only (because of jj side effects). A
tool whose *intent* is read-only is easier to reason about than one that mixes
reads and writes. Even if it does not become a separate binary, it should be a
separate module with a clear boundary.

The proposal's analysis of the ownership rules (Table in "Shared contract") is
clear and worth preserving regardless of whether the tools are split. Making
ownership explicit -- even within a monolith -- improves the code.

## Summary of recommendations

1. **Do not split into three binaries.** Keep bench as a single tool with
   subcommands. Extract vm-attach as a separate binary if privilege isolation
   is needed, but keep lifecycle and inspection in the same tool. The
   decomposition does not produce enough operational benefit to justify the
   coordination costs, the locking complications, the scripting overhead, and
   the configuration drift risks.

2. **If you do split, fix the locking.** The current proposal has TOCTOU races
   between vm-attach reading metadata and bench writing metadata. Either
   vm-attach must acquire the per-bench lock before reading, or bench must
   acquire the global lock during state transitions that affect VM attachment
   eligibility (shelve, destroy). The "lock scopes never overlap" property is
   a bug, not a feature.

3. **Specify the filesystem contract precisely.** If the filesystem is the
   interface between tools, treat it like an API: version the directory layout,
   specify atomicity requirements for metadata writes, specify the semantic
   contract for symlinks (not just their ownership), and test compatibility
   between tool versions. Anything less will produce "works on my machine"
   failures.

4. **Acknowledge that bench-index is not truly read-only.** Running `jj`
   commands has side effects. The proposal should say "bench-index intends to
   be read-only but invokes jj, which may write to the operation log and
   working-copy state" rather than claiming it "never modifies bench state."

5. **Design for scripting.** The three-tool split forces multi-step workflows
   that the monolith handles in one command. If you split, provide shell
   functions or a thin wrapper that composes the tools for common workflows
   (create-and-bind, merge-and-unbind-and-destroy). Otherwise, every user will
   write their own buggy wrapper scripts.

6. **Choose Option A for activate, but own the cost.** Document that scripted
   workflows need a state check before bind. Consider having `vm-attach bind`
   accept a `--activate` flag that calls `bench activate` as a convenience,
   even if it introduces a runtime dependency. This is the pragmatic middle
   ground between purity and usability.

7. **Resolve the single-binary question now.** The open question about
   busybox-style dispatch vs. separate binaries is a deployment decision that
   affects everything from versioning to testing to packaging. If the tools
   share a Rust workspace and a core library (which they will, given the shared
   config/metadata parsing), a single binary with subcommand groups (`bench
   lifecycle create`, `bench index list`, `bench vm bind`) gives you the
   logical separation without the operational overhead. This is what Docker
   did (docker build, docker run, docker ps are all one binary) and it works
   fine.

---

My overall assessment: the proposal is a thoughtful analysis of the concerns in
the bench system, and the ownership table and interaction patterns are valuable
artifacts worth keeping. But the leap from "these concerns are logically
separate" to "these should be separate binaries" does not follow from the
evidence presented. The system has a handful of users, a handful of VMs, and a
few dozen benches. At this scale, the coordination costs of multi-binary
deployment exceed the benefits of isolation. Split vm-attach out for privilege
reasons if needed. Keep everything else together. Revisit when there is a
concrete problem that the monolith cannot solve.
