# Design Review: Three-Tool Bench Split

**Reviewer**: Jessie Frazelle
**Date**: 2026-05-18

---

This review builds on my earlier review of the monolithic design. I am evaluating
whether the three-tool split (bench, bench-index, vm-attach) improves the
systems-level story -- particularly around virtiofsd, systemd, the host-guest
boundary, privilege separation, crash recovery, and the race conditions I flagged
previously.

Short version: the split is a net improvement for privilege separation and
failure isolation, but it introduces new coordination problems at tool
boundaries that need to be addressed explicitly. The virtiofsd and systemd
concerns from my first review are neither helped nor hurt by the split -- they
are orthogonal -- and most of the "not yet addressed" items from my previous
review remain unaddressed.

## Privilege Separation: The Real Win

The strongest argument for the three-tool split is privilege separation, and the
design undersells it. Let me be precise about what this buys you.

In the monolithic design, the `bench` binary needs:
- Read/write access to `<bench-root>/` (for lifecycle operations)
- Read/write access to `/var/lib/bench-mounts/` (for symlink management)
- Permission to call `systemctl start/stop` on `microvm@*.service` units
- Read access to jj/git state

That last bullet is the problem. `systemctl start/stop` on microvm units
typically requires either root or polkit authorization. In a NixOS setup, you
might have a polkit rule granting the bench user permission to manage
`microvm@*.service` units. But in the monolithic design, the binary that has
this privilege ALSO has the code paths for `bench merge` (which adds temporary
git remotes to source repos), `bench create` (which writes to potentially
arbitrary paths if the source is a local repo), and `bench sync`. That is a
lot of code with the keys to systemd.

With the split, only `vm-attach` needs systemctl access. `bench` and
`bench-index` never touch systemd. This means:

1. **You can run vm-attach with elevated privileges (setuid, polkit, sudo
   rule) while bench and bench-index run as a normal user.** This is the
   classic privilege separation pattern from OpenSSH (ssh vs. ssh-keysign) and
   it is the right call here.

2. **The attack surface for privilege escalation shrinks dramatically.**
   vm-attach is ~100 lines of logic: validate bench exists, validate VM state,
   atomic symlink swap, systemctl start/stop. That is auditable. The bench tool
   with its git remote manipulation, jj shelling, and repo cache management is
   orders of magnitude more complex and harder to audit for privilege escalation
   paths.

3. **If vm-attach is the only binary that writes to `/var/lib/bench-mounts/`,
   you can enforce this with filesystem permissions.** Set
   `/var/lib/bench-mounts/` to be owned by a dedicated group, make vm-attach
   setgid to that group, and now even a compromised bench tool cannot create
   rogue symlinks.

The design mentions this ("If the system requires elevated privileges for these
operations, only vm-attach needs them") but does not commit to a specific
privilege model. It should. The split creates the opportunity for real privilege
separation, and without actually deploying it (via permissions, polkit rules,
or at minimum filesystem ownership), the split is just cosmetic from a security
standpoint.

**Recommendation**: Specify the privilege model. At minimum: `/var/lib/bench-mounts/`
should be owned by `root:bench-vm` with mode 0770, vm-attach should be setgid
`bench-vm`, and the bench and bench-index binaries should not be in the
`bench-vm` group. This makes the ownership boundary enforceable, not just
conventional.

## The TOCTOU Story: Better, But Not Resolved

My original review flagged the race condition in the attach flow: between
updating the symlink and starting the VM, another process could modify the
symlink. The monolithic design addressed this with the global lock at
`<bench-root>/.lock`.

With the split, symlink management is exclusively in vm-attach, which holds
the global lock for the entire bind/unbind sequence. This is an improvement
in clarity -- there is exactly one tool that creates, modifies, or removes
symlinks, and it always holds the global lock while doing so. In the monolith,
you had to reason about whether `bench shelve` or `bench destroy` might
interact with the symlink concurrently. Now the answer is simple: they cannot,
because they do not write symlinks.

But a new TOCTOU surface appears at the tool boundary. Consider:

```
bench destroy my-feature     # checks symlinks, sees no VM attached, proceeds
                              # ... time passes during rm -rf ...
vm-attach bind my-feature vm-1  # reads metadata, sees bench exists, proceeds
```

The bench tool checks for VM attachment (reads symlinks), sees none, and starts
deleting `data/my-feature/`. Concurrently, vm-attach reads `meta/my-feature.toml`,
confirms the bench exists and is active, creates a symlink pointing to
`data/my-feature/`, and starts the VM. Now virtiofsd resolves the symlink to a
directory that is being deleted or has been deleted. The VM either gets EIO on
every operation or, worse, the directory gets recreated by a subsequent `bench
create` with the same name and the VM ends up serving a completely different bench.

This race exists because `bench destroy` and `vm-attach bind` do not share a
lock. The per-bench lock in `bench` and the global lock in `vm-attach` are
independent. The design says "These lock scopes never overlap, making deadlocks
impossible by construction" -- and that is true, but deadlock freedom is not
the only property you need. You also need mutual exclusion between operations
that conflict, and `destroy` + `bind` on the same bench absolutely conflict.

**Solutions:**

1. **vm-attach acquires the per-bench flock before the global lock.** This is
   the simplest fix: before binding, vm-attach flocks
   `meta/<bench-name>.toml`, then acquires the global lock. bench destroy also
   holds the per-bench flock. Now they cannot race. But this introduces a
   lock ordering requirement (per-bench before global) that must be documented
   and enforced, and it means vm-attach now needs write access to the meta
   file (for flock), which weakens the "vm-attach never writes metadata"
   property. Actually -- flock does not require write access to the file.
   `flock` on a file descriptor opened read-only works fine on Linux. So
   vm-attach can acquire a shared or exclusive flock on
   `meta/<bench-name>.toml` opened O_RDONLY. This preserves the "does not
   write metadata" invariant while gaining mutual exclusion.

2. **bench destroy acquires the global lock.** Before deleting, bench acquires
   the global lock at `<bench-root>/.lock`. This is heavy-handed (destroy
   blocks all bind/unbind operations) but simple and safe.

3. **Sentinel file.** Before deleting, bench creates a sentinel
   (e.g., `meta/<bench-name>.destroying`). vm-attach checks for this sentinel
   before binding. This is racy unless combined with locking.

**Recommendation**: Option 1. Have vm-attach flock `meta/<bench-name>.toml`
(read-only) before acquiring the global lock. Have bench destroy hold the
per-bench flock for the entire deletion sequence. Document the lock ordering.

## Crash Recovery Across Tool Boundaries

My original review recommended an intent-log approach: before starting a
multi-step sequence (like attach), write an intent record, execute steps, then
clear the intent. This was not adopted in the monolithic design. With three
tools, the need is more acute.

In the monolith, crash recovery for attach meant one tool had inconsistent
state to deal with. In the split, a crash during `vm-attach bind` leaves state
that vm-attach must recover from, but `bench` might also observe the
inconsistency (a symlink pointing to a bench whose VM is not running, or a
symlink pointing to a bench that has since been shelved).

The failure modes during `vm-attach bind`:

| Crash point               | Symlink state     | VM state  | Metadata state |
|---------------------------|-------------------|-----------|----------------|
| After lock, before symlink | No symlink       | Stopped   | Unchanged      |
| After symlink, before VM start | Symlink exists | Stopped   | Unchanged      |
| After VM start fails      | Symlink removed (per spec) | Stopped | Unchanged |
| After VM start succeeds, before lock release | Symlink exists | Running | Unchanged |

The second row is the problem case. The symlink exists but the VM is not running.
If the tool crashed here (SIGKILL, power loss, OOM kill), the global lock is
released (flock semantics), but the symlink is dangling. Next time someone runs
`vm-attach bind other-bench vm-1`, vm-attach sees the symlink, thinks the VM
is bound, and errors out. The user has to manually `vm-attach unbind` first,
but `vm-attach unbind my-feature` might also be confused if the bench has since
been destroyed.

The design's "Stale attachments" section from the original spec says `bench
detach` handles stale symlinks gracefully. But in the split, it is `vm-attach
unbind` that handles this. The question is whether vm-attach has enough
information to detect and recover from the stale state.

vm-attach can detect staleness: the symlink exists but `systemctl is-active
microvm@<vm>.service` returns inactive. In this case, vm-attach should be
able to remove the stale symlink as part of the bind operation, without
requiring the user to unbind first. The bind flow should be:

1. Acquire global lock.
2. Check for existing symlink at `/var/lib/bench-mounts/<vm-name>`.
3. If symlink exists:
   a. Check if VM is running. If yes, error (VM is actively bound).
   b. If VM is not running, the symlink is stale. Log a warning and remove it.
4. Proceed with bind.

This is self-healing and avoids the need for an explicit intent log in
vm-attach. But it means vm-attach needs the policy: "a symlink with no running
VM is always considered stale and can be cleaned up." This seems correct -- a
symlink only has meaning when the VM is running, because virtiofsd resolves it
at startup.

**For bench lifecycle operations**, the crash recovery story is actually simpler
in the split. `bench create` and `bench fork` are purely filesystem operations
with atomic rollback (delete partial directory on failure). `bench destroy` is
idempotent. `bench merge` and `bench sync` use temporary git remotes that are
cleaned up on failure. None of these interact with VMs or symlinks, so there
is no cross-domain inconsistency to recover from.

**Recommendation**: Add stale symlink detection to the `vm-attach bind` flow
as described above. This handles the most common crash recovery scenario
(tool or system crash between symlink creation and VM start) without requiring
an intent log.

For the truly paranoid case (crash between VM stop and symlink creation during
re-bind), vm-attach could write a small intent file
(`/var/lib/bench-mounts/<vm-name>.intent`) before stopping the VM and remove it
after the symlink is in place. On startup, any `.intent` file without a
corresponding symlink indicates an interrupted bind. But this is probably
over-engineering for a system managed by a single operator. The stale symlink
detection is sufficient.

## The Locking Split: Per-Bench, Global, None

The design proposes:
- **bench**: per-bench flock on `meta/<bench-name>.toml`
- **vm-attach**: global flock on `<bench-root>/.lock`
- **bench-index**: no locks

This is sound in principle, with the cross-tool race I described above as the
main gap. Let me evaluate each:

**bench-index with no locks**: Correct. TOML writes are atomic (write to temp +
rename), so bench-index always reads a consistent metadata file. jj repos have
their own internal locking, so concurrent `jj log` queries are safe. The worst
case is bench-index reads a listing mid-create and either sees or does not see
the new bench. That is fine -- it is a point-in-time snapshot and the user
retries.

However, there is a subtle issue: bench-index reads the symlink directory to
determine VM attachment. If vm-attach is mid-bind (global lock held, symlink
being swapped), bench-index could read a partially-updated symlink state.
Because the symlink swap is atomic (`symlink()` + `rename()`), bench-index
will see either the old or new symlink, never a corrupt state. This is correct.
But if bench-index reads the symlink, then reads the metadata, there is a
window where the attachment state and metadata are inconsistent. For a read-only
monitoring tool, this is acceptable -- eventual consistency is fine for display
purposes.

**bench with per-bench locks**: Correct for serializing lifecycle operations on
the same bench. Two concurrent `bench shelve` calls on the same bench are
safely serialized. Two concurrent operations on different benches proceed in
parallel, which is the right behavior.

**vm-attach with global lock**: Necessary to enforce the one-VM-per-bench
constraint, which requires scanning all symlinks. The global lock scope is
tight: only held for the duration of bind/unbind. This is fine operationally --
bind and unbind are fast (the slow part is the VM boot, but the lock can be
released after the symlink is in place and before the VM finishes booting...
actually no, the design holds the lock through VM start. This is correct
because you need to prevent another bind from racing during the window between
symlink creation and VM start, but it means bind latency is dominated by VM
start time, and all other bind/unbind operations are blocked for that duration).

One concern: if a VM takes 30 seconds to start and the global lock is held the
whole time, no other bind/unbind can proceed. For a system with a handful of
VMs this is fine. If you scale to dozens of VMs, this serialization becomes a
bottleneck. A per-VM lock (in addition to the global lock held briefly for the
symlink scan) would allow concurrent binds to different VMs. But this is
premature optimization for the current scale.

## virtiofsd: The Split Changes Nothing

The three-tool split is a CLI decomposition. It does not change anything about
how virtiofsd operates, how the VM boots, how the virtiofs mount is configured,
or how the guest caching works. All the concerns from my previous review apply
unchanged:

- **virtiofsd crash detection**: `bench-index status` (formerly `bench status`)
  still checks the VM's systemd unit but does not check
  `microvm-virtiofsd@<vm>.service` independently. If virtiofsd crashes but the
  VM unit stays active, the bench is inaccessible but `bench-index status`
  reports it as attached and running. This was not addressed in the original
  design and is not addressed here. Since bench-index is the tool that reports
  status, it should check both `microvm@<vm>.service` and
  `microvm-virtiofsd@<vm>.service`. Or better: vm-attach should have a
  `vm-attach status <vm>` command that checks both and reports health. This
  would be a natural addition -- vm-attach owns the VM relationship, so it
  should own VM health reporting.

- **virtiofsd thread pool size**: Still not mentioned. This is a performance
  knob that matters a lot for the metadata-heavy git/jj workload. It belongs
  in the NixOS configuration, but the bench tooling should at minimum document
  the recommended value.

- **virtiofs caching mode**: Still not documented. The constraint is unchanged:
  `cache=auto` (the default) preserves real-time host visibility.
  `cache=always` would break `bench-index status` and any host-side monitoring.
  This must be documented somewhere in the system, whether in the bench design
  or the NixOS VM configuration.

- **DAX**: Still not discussed. Same concerns apply.

The one place the split could theoretically affect virtiofsd behavior is in
the timing of bind operations. In the monolith, `bench attach` atomically
handles both the symlink and the systemctl restart. In the split, vm-attach
does the same thing -- just from a different binary. The virtiofsd restart
sequence is identical either way.

## bench-index as a Security Boundary

The design claims bench-index is "strictly read-only" and "a tool that cannot
write cannot corrupt." This is a meaningful property, but let me be precise
about what it gives you and what it does not.

**What it gives you:**

1. bench-index can be run by any user with read access to the bench root and
   mount directory. No write permissions needed. You could give a monitoring
   system or dashboard read-only filesystem access and point bench-index at
   it, with confidence that it will not modify state.

2. The bench-index binary can be audited for the read-only property. If you see
   `open(..., O_WRONLY)` or `open(..., O_RDWR)` in strace output, that is a
   bug. This is a testable invariant, which is better than a comment saying
   "this should not write."

3. bench-index bugs cannot cause data loss. A crash in bench-index mid-read is
   a no-op. There is no state to corrupt.

**What it does NOT give you:**

1. It is not a security boundary in the traditional sense (like a sandbox or
   privilege separation). bench-index runs with the same UID as bench and
   vm-attach (unless you explicitly configure otherwise). It can read anything
   those tools can read, including metadata, repo contents, and symlink targets.
   The read-only property is enforced by the tool's implementation, not by the
   kernel.

2. bench-index shells out to `jj` for repo queries. If a malicious bench
   directory contains a crafted `.jj/` or `.git/` directory with hooks or
   configs that execute arbitrary code on `jj log`, bench-index becomes an
   execution vector. This is not specific to the split -- the monolith had the
   same issue -- but calling bench-index "safe" because it is read-only could
   create a false sense of security if the jj queries themselves are not safe.

3. Information disclosure is still possible. A monitoring system running
   bench-index can see all bench names, descriptions, repo paths, and jj
   history. If any of this is sensitive, read-only does not help.

**Net assessment**: The read-only property is a meaningful software engineering
property (reduces the blast radius of bugs) but not a meaningful security
property unless you actually deploy it with different filesystem permissions or
a different UID. If you do deploy it differently, then it becomes genuinely
useful -- a monitoring daemon running as a read-only user can safely run
bench-index without risking state corruption.

## The activate Question

The design recommends Option A: vm-attach refuses to bind to a shelved bench,
and the user must explicitly run `bench activate` first. This is the right
call, for exactly the reasons stated (vm-attach should not write metadata it
does not own). But let me dig into the systems-level implications.

In the monolith, `bench attach` implicitly activated a shelved bench. This was
a single process holding a single lock, updating metadata and then managing the
symlink and VM. In the split, activation and binding are separate operations by
separate tools, which means they are not atomic.

Consider:
```
bench activate my-feature    # sets state = "active" in metadata
# ... power failure here ...
vm-attach bind my-feature vm-1   # never runs
```

The bench is now active with no VM attached. This is... fine, actually. "Active
with no VM" is a valid state. The bench just sits there, waiting for a VM to be
bound. No data loss, no inconsistency.

What about the reverse?
```
bench activate my-feature     # sets state = "active"
vm-attach bind my-feature vm-1  # creates symlink, starts VM
# VM is running, bench is active -- all good
bench shelve my-feature       # ERROR: bench has VM attached
```

This is also fine. `bench shelve` checks for VM attachment (reads symlinks) and
refuses if a VM is attached. The split correctly prevents shelving an attached
bench.

The potential issue is the two-command UX:
```
bench activate my-feature && vm-attach bind my-feature vm-1
```

If `bench activate` succeeds but `vm-attach bind` fails (e.g., VM is busy), the
bench is active but unattached. The user might forget they activated it. This is
a minor UX annoyance, not a correctness issue. `bench-index list --state active`
will show it, and the user can shelve it again or bind a different VM.

I would not reconsider Option B (vm-attach calls bench) for this. The
separation of concerns is worth the extra command.

## Symlink Ownership in vm-attach

Having a single tool own all symlink operations is an improvement. In the
monolith, the same binary that parsed git remotes and ran jj commands also
created symlinks in `/var/lib/bench-mounts/`. A bug in the merge code could
theoretically corrupt state that affects symlink operations if shared data
structures were involved.

With the split, vm-attach is the sole writer to `/var/lib/bench-mounts/`.
The other tools only read symlinks. This means:

1. **The atomic symlink swap only needs to be correct in one place.** I flagged
   the `symlink()` + `rename()` requirement in my first review. Now that code
   lives exclusively in vm-attach, and it can be tested in isolation with a
   mock mount directory.

2. **Symlink consistency is vm-attach's invariant to maintain.** If you ever
   find a broken symlink in the mount directory, the bug is in vm-attach, full
   stop. No need to investigate bench lifecycle code.

3. **The TOCTOU issue from my first review is easier to analyze.** The race
   window is entirely within vm-attach's control. Between `symlink()` to temp
   path and `rename()` over target, the only other process that could interfere
   is another vm-attach instance, which is blocked on the global lock.

But there is a new concern: **bench reads symlinks to check attachment status.**
`bench destroy` and `bench shelve` read the symlink directory to verify no VM
is attached before proceeding. This read happens outside the global lock (bench
does not hold the global lock). So between bench reading "no VM attached" and
bench proceeding with the destructive operation, vm-attach could bind a VM.
This is the race I described in the TOCTOU section above.

The fix (vm-attach flocking the per-bench metadata file before binding)
addresses this. But it means the "symlink ownership is exclusively in vm-attach"
story is not quite as clean as presented -- the coordination requires both tools
to participate in a locking protocol.

## Status of Previously Unaddressed Items

My first review listed several items as "not yet addressed." Here is where each
stands in the three-tool design:

### virtiofsd crash detection
**Still unaddressed.** The split does not change the situation. bench-index
status (formerly bench status) checks the VM unit but not virtiofsd
independently. As noted above, consider adding a `vm-attach status` command
that checks virtiofsd health, since vm-attach owns the VM relationship.

### UID mapping assumptions
**Still unaddressed.** The three-tool split does not change UID mapping
behavior. virtiofsd still runs with whatever UID mapping the NixOS
configuration specifies. The guest agent UID still maps to a host UID. This
should be documented regardless of how many tools you have.

### virtiofsd thread pool size / performance tuning
**Still unaddressed.** The split does not affect performance configuration.
The thread pool size is in the NixOS config, and the bench tooling should
document recommended values for the metadata-heavy workload.

### virtiofs caching mode documentation
**Still unaddressed.** The `cache=auto` constraint applies regardless of the
tool split. This needs to be documented somewhere.

### Clear ephemeral on attach
**Still not adopted.** The original design cleared ephemeral on shelve only. The
three-tool design clears ephemeral on shelve (via `bench shelve`). Since
vm-attach does not modify the data directory, clearing ephemeral on bind would
require either vm-attach to write to the data directory (violating ownership)
or the user to clear it manually. Option A (the recommended approach) means
the user runs `bench activate` before `vm-attach bind`. The `bench activate`
command could clear ephemeral as part of activation, which would be a natural
fit -- reactivation implies a fresh session. This is a better place for it
than the monolith's "clear on attach," because it keeps the filesystem
modification in the bench tool where it belongs.

**Recommendation**: `bench activate` should clear `ephemeral/`. This preserves
the ownership boundary (bench owns the data directory) while ensuring stale
ephemeral data is removed before a new VM session.

### Signal handling / cleanup on SIGINT
**Still unaddressed, but the blast radius is smaller.** In the monolith, SIGINT
during attach could leave inconsistent state across both the metadata and
symlink domains. In the split:
- SIGINT during `bench create/fork/destroy` affects only the bench directory
  and metadata. The atomic rollback (delete partial directory) still applies.
- SIGINT during `vm-attach bind` affects only the symlink and VM state. The
  stale symlink detection (described above) handles most cases.
The split does not eliminate the need for signal handling, but it reduces the
inconsistency surface for each tool.

### Crash recovery / intent log
**Partially addressed by the split's structure.** The per-tool failure modes
are simpler (see "Crash Recovery" section above). An explicit intent log is
less necessary if vm-attach implements stale symlink detection. But it is not
formally addressed in the design.

### chmod readonly repos
**Still not adopted.** The split does not change the host-guest boundary or
virtiofsd security model. The read-only convention remains unenforced at the
filesystem level.

### Resource limits / btrfs qgroups on ephemeral
**Still unaddressed.** The split does not affect resource management.

### Backup/snapshot via btrfs subvolumes
**Still unaddressed.** The `bench fork` command provides a manual
point-in-time copy, which partially addresses this.

## Open Questions from the Design

The design lists four open questions. My take:

### 1. Naming

Use a shared prefix: `bench`, `bench-index`, `bench-vm`. The `vm-attach` name
is generic -- in a system with multiple kinds of VMs or a future where the
tool manages more than just microVMs, a generic name causes confusion.
`bench-vm` makes it clear this is part of the bench ecosystem. Also,
tab-completion for `bench<TAB>` discovering all three tools is a real usability
win.

### 2. Single binary with subcommand routing

I would avoid the busybox pattern. It complicates the privilege separation
story: if there is one binary, you cannot setgid only the VM management
subcommands. You would need internal privilege dropping, which is more error-prone
than having separate binaries with different filesystem permissions. Separate
binaries is the right call for the security model I described above.

However, if privilege separation is not implemented (i.e., all three run as the
same user with the same permissions), then a single binary with a shared
library is simpler to deploy and the split is purely a logical separation. In
that case, the subcommand routing (`bench lifecycle create`, `bench index list`,
`bench vm bind`) is fine. But I would push for the separate-binary model
because it enables real privilege separation.

### 3. bench activate UX

Option A is correct, as discussed above. The extra command is a small cost.

### 4. Future bench-index capabilities

Keep it as a CLI tool for now. A daemon mode introduces state (caches,
inotify watches) that complicates the "read-only, cannot corrupt" story. If
you want a daemon later, build it as a separate component that wraps
bench-index, rather than adding state to bench-index itself.

## New Concerns Introduced by the Split

### Versioning and compatibility

Three independent tools sharing a filesystem contract means you need to think
about version skew. What if bench v2 writes a new metadata field that
bench-index v1 does not understand? The `schema = 1` versioning in the TOML
format helps, but the shared config file, directory layout conventions, and
symlink semantics are also part of the contract.

**Recommendation**: Define a contract version that covers the directory layout
and symlink conventions, not just the TOML schema. All three tools should
check this version and fail gracefully if they encounter an incompatible layout.

### Error messages across tools

The original design had excellent error messages with actionable guidance
("To detach it first, run: bench detach auth-fix"). With three tools, these
cross-references become cross-tool references:

```
Error: Bench "my-feature" is shelved.
To activate it first, run: bench activate my-feature
```

This is in the design and it is good. But consider: the user runs `vm-attach
bind` and gets an error telling them to run `bench activate`. If `bench` is not
installed or not in PATH, this is confusing. The error messages should at
minimum validate that the referenced tool exists before suggesting it. Or
document that all three tools are required to be installed together.

### Discoverability

A new user encounters the system for the first time. With the monolith, `bench
--help` shows everything. With three tools, the user needs to know that three
tools exist. `bench --help` should mention bench-index and vm-attach (or
bench-vm), and vice versa. A `bench help` command that lists all three tools
and their purposes would be valuable.

## Summary

The three-tool split is a good architectural decision. The primary benefit is
privilege separation -- vm-attach can run with elevated privileges while bench
and bench-index run as a normal user. The secondary benefit is failure isolation
-- a bug in lifecycle code cannot affect VM binding, and a bug in the read-only
indexer cannot affect anything.

The main risks introduced by the split are:

1. **Cross-tool races**, particularly `bench destroy` racing with `vm-attach
   bind`. Fix by having vm-attach flock the per-bench metadata (read-only)
   before acquiring the global lock.

2. **Crash recovery at tool boundaries.** The stale symlink detection approach
   (a symlink with no running VM is always stale) handles the common case
   without needing an intent log.

3. **Version skew between tools.** Define a contract version and check it.

The virtiofsd/systemd/performance concerns from my original review are
orthogonal to the split and remain unaddressed. They should be tracked
separately and resolved regardless of whether the monolith or three-tool
architecture is chosen.

**Net assessment**: Ship the split. Implement the privilege separation properly
(filesystem ownership on `/var/lib/bench-mounts/`, setgid on vm-attach). Add
the cross-tool locking fix. Address the virtiofsd items from my first review.
The split makes the system easier to reason about, easier to audit, and easier
to secure.

---

## Items for the design to address

**Must fix:**

- Cross-tool race between `bench destroy`/`bench shelve` and `vm-attach bind`.
  The per-bench flock must be acquired by vm-attach before binding.
- Stale symlink detection in `vm-attach bind` (auto-cleanup of symlinks with
  no running VM, with a warning).
- Privilege model for `/var/lib/bench-mounts/`: specify ownership, permissions,
  and how vm-attach gets write access.

**Should fix:**

- `bench activate` should clear `ephemeral/` to prevent stale scratch data in
  new sessions.
- Error messages referencing other tools should note the tool name prominently
  or verify the tool is available.
- Contract versioning beyond just `schema = 1` in TOML.
- `bench --help` should reference the other tools in the ecosystem.
- Rename `vm-attach` to `bench-vm` for discoverability and to match the
  naming family.

**Carried forward from previous review (still relevant):**

- virtiofsd crash detection (check `microvm-virtiofsd@<vm>.service` health).
- UID mapping documentation.
- virtiofsd thread pool size recommendation.
- virtiofs caching mode documentation (`cache=auto` constraint).
- Signal handling in CLI tools (especially vm-attach).
- chmod readonly repos on host side as defense-in-depth.
- Resource limits on `ephemeral/` (btrfs qgroups).
