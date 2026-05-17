# Design Review: managed-benches

**Reviewer**: Bryan Cantrill
**Date**: 2026-05-17

---

Alright, let me start by saying: I like the bones of this. The separation of
persistent workspace state from ephemeral compute is the right abstraction. The
idea that benches outlive VMs, that you can observe agent work from the host via
jj, that you never have to enter a VM to understand what happened -- this is all
correct. This is the kind of thinking you get from someone who has actually
operated infrastructure and knows that the VM is not the thing you care about;
the *work* is the thing you care about.

But -- and you knew there was a but -- there are some serious gaps here, and
they are exactly the gaps that will bite you at 2 AM when you have a dozen
agents running and something has gone sideways. Let me walk through them.

## 1. The symlink is a lie (or: what happens when the ground shifts)

The symlink indirection at `/var/lib/bench-mounts/<vm-name>` is clever. I mean
that genuinely. You avoid having to rebuild NixOS configuration on every bench
swap, and virtiofsd resolves the symlink at startup, so the Nix config is
truly immutable. Good.

But let's talk about what happens when reality diverges from your model.

The design says (in the "Stale attachments" section): "If a VM crashes or is
stopped externally, the metadata and symlink become stale." And then it says
`bench detach` handles this gracefully. Fine. But what about the *other*
direction? What if someone -- a script, another tool, a well-meaning operator
-- changes the symlink directly? Now you have a VM serving bench data that
doesn't match what the metadata says. `bench status` will tell you that
`bench-foo` is attached to `vm-1`, but `vm-1` is actually serving
`bench-bar`'s data directory.

This is a class of problem I call **metadata/reality divergence**, and it is
the single most common source of operational misery in systems that maintain a
separate model of the world. You have exactly two files that together describe
the attachment: the symlink on disk and the `vm` field in the TOML. They can
independently disagree. The design does not describe any reconciliation
mechanism.

What I want to see: `bench status` should not just check whether the systemd
unit is running. It should read the symlink target and verify that it matches
the bench the metadata claims. If they disagree, that is not a warning --
that is a **screaming error**. And `bench attach` should verify the symlink
state *before* trusting it, not just overwrite it. You want a
belt-and-suspenders check: if the symlink exists and points somewhere
unexpected, stop and make the operator decide what to do.

Additionally: what happens if `/var/lib/bench-mounts/` does not exist? What if
the bench tool lacks permission to create symlinks there? These are the kind of
"first five minutes of setup" failures that, if they produce a confusing error,
will make an operator immediately distrust the tool.

## 2. The flock concurrency model: necessary but not sufficient

The design says: "Use file locks (`flock`) on `meta/<bench-name>.toml` to
prevent races on bench state transitions and VM attachment."

Okay. flock is fine for what it does. It is advisory, it is per-file, it
works across processes. But let me enumerate the things it does *not* protect
you from:

**Cross-bench atomicity**: `bench attach` needs to enforce a global invariant:
a VM may serve exactly one bench at a time. Locking the bench TOML prevents
two concurrent `bench attach` calls from racing on the *same bench*, but it
does nothing to prevent two concurrent calls from attaching *different benches*
to the *same VM*. You need a lock on the VM, not just on the bench.

Think about it: Process A locks `meta/bench-foo.toml`, sees that `vm-1` is
free, proceeds to attach. Process B locks `meta/bench-bar.toml`, sees that
`vm-1` is free (because bench-foo's TOML hasn't been updated yet and
bench-bar's TOML says nothing about vm-1), proceeds to attach the same VM.
Now you have two processes stopping and starting the same systemd unit,
rewriting the same symlink, and the metadata for both benches claims to own
`vm-1`. This is a real race, and flock on per-bench TOML files does not
prevent it.

The fix is straightforward: you also need a lock file per VM. Something like
`/var/lib/bench-mounts/<vm-name>.lock`. Or you need a single global lock for
all attach/detach operations, which is simpler but coarser.

**The attach sequence is not atomic**: Steps 4-7 of `bench attach` involve
stopping a systemd unit, updating a symlink, starting a systemd unit, and
writing metadata. This is four operations, and failure at any point leaves you
in a partially-applied state. The design acknowledges part of this: "If step 6
fails (VM fails to start), the symlink is left in place but the metadata is
not updated." But what about step 4 failing? If `systemctl stop` fails -- and
it can fail, because the unit might be in a `deactivating` state, or D-Bus
might time out, or the unit might have dependencies that block shutdown --
where does that leave you? The design does not say.

And what about the window between step 4 and step 6? During that window, the
VM is stopped. If the operator runs `bench status` during that window, what do
they see? The metadata still says the old bench is attached, but the VM is
down. Is this a "stale attachment"? Is it a normal transient state? There is no
way for the operator to distinguish "attach is in progress" from "something
went wrong." You need a way to communicate that a state transition is in
flight. This could be as simple as a `vm_state = "attaching"` field in the
TOML, or a PID file, or *something*.

## 3. systemd is not a function call

The design treats `systemctl stop` and `systemctl start` as if they are
synchronous, reliable, deterministic operations. They are not. Let me count
the ways systemd can ruin your day:

- **Timeout**: The service might take longer to stop than the default timeout.
  virtiofsd in particular can hang if the guest has outstanding I/O. Does the
  bench tool wait indefinitely? Does it use `--no-block` and poll? Does it set
  a timeout? The design does not say.

- **Dependency ordering**: `microvm@<vm-name>.service` presumably has
  dependencies (virtiofsd, network setup, etc.). If a dependency fails to
  start, the VM unit may enter a `failed` state. Does the bench tool check the
  unit state after starting it? Does it differentiate between "starting" and
  "running"? Does it wait for the unit to reach `active (running)` before
  declaring success?

- **Restart loops**: If the VM unit fails and systemd's restart policy kicks
  in, you might get a unit that is perpetually cycling between `activating` and
  `failed`. `bench status` needs to handle this.

- **D-Bus unavailability**: `systemctl` talks to systemd via D-Bus. If D-Bus
  is congested or the system is under memory pressure, `systemctl` can hang or
  fail. This is rare but it happens exactly when you are already having a bad
  day.

I want to see the design acknowledge these failure modes explicitly. What does
the bench tool do when `systemctl start` returns a non-zero exit code? What
does it do when `systemctl start` returns zero but the unit is not actually
running five seconds later? These are not hypothetical -- these are the normal
operating conditions of a system that manages VMs via systemd.

## 4. virtiofsd: the elephant in the room

The design mentions virtiofsd exactly twice, both times in passing. But
virtiofsd is arguably the most critical component in this architecture. It is
the process that actually serves the filesystem to the VM. And it has its own
set of failure modes that the design completely ignores:

- **virtiofsd crashes**: If virtiofsd dies while the VM is running, the guest
  sees I/O errors on `/bench`. Any agent work in progress that has not been
  fsynced is lost. Does the bench tool detect this? Can `bench status` tell you
  that the VM is running but its filesystem backend is dead?

- **virtiofsd startup race**: virtiofsd needs to be ready before the VM boots,
  because the guest expects to mount `/bench` on boot. If the VM starts before
  virtiofsd has created its socket, the guest mount fails. The NixOS microvm
  module presumably handles this ordering, but the design should explicitly
  state this assumption and what happens if it is violated.

- **Symlink resolution timing**: The design says "virtiofsd resolves the
  symlink at startup." But *when* during startup? If virtiofsd resolves the
  symlink before the bench tool has finished updating it (because the tool
  updates the symlink in step 5 but virtiofsd starts resolving in step 6
  before the symlink write is fully visible), you get the old bench's data.
  This is probably not a real risk on Linux (symlink updates are atomic), but
  the design should be explicit about why this is safe. The fact that I have
  to think about it means it deserves a sentence.

- **virtiofsd and file locking**: virtiofsd's handling of POSIX locks and
  flock is... nuanced. If agents inside the VM are using file locks (and they
  might be -- jj and git both use them), and virtiofsd does not faithfully
  proxy those locks, you can get repository corruption. The design should state
  whether the virtiofsd configuration enables lock proxying and what the
  implications are.

## 5. Error reporting: tell me *why*

The design describes several error conditions but consistently fails to
describe the *content* of error messages. For example:

- "If it is [attached], error with a message naming the current bench." Good,
  you name the bench. But do you also name the VM? Do you tell the user *how*
  to resolve it (`bench detach <bench-name>` first)?

- "If two repos would produce the same name, creation fails with an error."
  What error? Does it name both repos? Does it suggest the `<source>:<mode>:<name>`
  syntax?

- "If step 5 fails (e.g., conflicts during rebase), the command aborts,
  removes the temporary remote, and reports the conflict." What does "reports
  the conflict" mean? Does it show the conflicting files? Does it show the jj
  conflict markers? Does it suggest next steps?

I am fanatical about error messages. A good error message is the difference
between an operator resolving a problem in 30 seconds and an operator spending
30 minutes grepping logs and reading source code. Every error message should
answer three questions: **What happened? Why did it happen? What can I do
about it?** The design should mandate this as a principle and give examples of
what good error messages look like for the critical failure modes.

## 6. "Creation is atomic" -- is it, though?

The design says: "Creation is atomic: if any step fails, the partially-created
data directory is deleted and the error is reported."

This is the right intent, but let me ask some uncomfortable questions:

- If step 2 fails halfway through (say, the second of three repos fails to
  clone), do you delete the entire data directory including the repos that
  *did* clone successfully? Those might be large. The user might want to
  retry without re-cloning the ones that worked. But if you keep them, the
  state is inconsistent with the "atomic" promise.

- If the *deletion* of the partially-created directory fails (disk full,
  permissions, NFS weirdness, btrfs subvolume issues), what happens? You now
  have a zombie data directory with no corresponding metadata. Does `bench list`
  show it? It should not, because there is no TOML. But does anything ever
  clean it up? The design has `bench gc` for repo cache, but not for orphaned
  data directories.

- Step 6 writes the metadata TOML. If the process crashes between creating the
  data directory (step 1) and writing the TOML (step 6), you have data with no
  metadata. If the process crashes between writing the TOML and reaching
  "success," the TOML might be partially written (a truncated TOML file). Does
  the tool handle a corrupt or incomplete TOML file, or does it panic?

For true atomicity, you want to write the TOML to a temporary file and rename
it into place (rename is atomic on POSIX filesystems). The design should
specify this. And you want a startup or periodic consistency check that detects
orphaned data directories and corrupt TOML files.

## 7. The `bench merge` temporary remote: a landmine

The merge workflow adds a temporary git remote (`bench-merge-tmp`) to the
*source* repository, operates on it, and then removes it. This is a mutation
of a repository that the user cares deeply about. Let me enumerate the ways
this can go wrong:

- **Concurrent merges to the same source repo**: If two `bench merge`
  operations target the same source repo simultaneously, they will both try to
  create a remote named `bench-merge-tmp`. The second one fails. The design
  says nothing about locking the source repo.

- **Crash during merge**: If the process crashes after adding the remote but
  before removing it, the source repo has a dangling remote pointing at a
  bench data directory. If the bench is later destroyed, that remote points at
  nothing. This is mostly harmless, but it is confusing to find
  `bench-merge-tmp` in your remotes when you are not expecting it.

- **The name `bench-merge-tmp`**: It is not namespaced. If the user already
  has a remote with this name (unlikely but not impossible), the tool will
  either overwrite it or fail. Use a name that is namespaced and includes a
  timestamp or PID, like `bench-merge-<bench-name>-<pid>`.

- **Partial rebase state**: If `jj` or `git` leaves the source repo in a
  conflicted rebase state, the repo is now in a state that affects all other
  work in that repo. The design says the command "aborts" on conflict, but what
  does "abort" mean mechanically? Is it `jj rebase --abort`? Is it
  `git rebase --abort`? The design should be specific.

## 8. What is the observability story?

The design has `bench status`, `bench list`, `bench diff`, and `bench log`.
These are good for *querying* state. But what about *understanding what
happened*? Let me ask some pointed questions:

- **Is there a log?** When I run `bench attach`, does it log what it did? If I
  come back an hour later and find a bench in a weird state, can I see a
  history of operations? The design mentions no logging whatsoever. This is a
  tool that manages systemd units, rewrites symlinks, and mutates git repos. It
  *must* have structured logging. At minimum, every state transition (attach,
  detach, activate, deactivate, archive, merge, destroy) should be logged with
  a timestamp, the operator who initiated it, and the outcome.

- **Is there a way to see all VMs and their attachment state?** `bench list`
  shows benches and their attached VMs, but what about VMs that are not
  attached to any bench? If I have five VMs and three are attached to benches,
  I want to see the two free ones without having to cross-reference `bench list`
  output with `systemctl list-units 'microvm@*'`. A `bench vms` command would
  be valuable.

- **Timing information**: `bench status` shows the current state but not *when*
  things happened. When was this bench created? When was the VM attached? When
  was the last merge? How long has this agent been running? The `created` field
  is in the TOML, but there is no `attached_at`, no `last_merge`, no activity
  timestamps. For an operational tool, *when* is almost as important as *what*.

- **Machine-readable output**: The design describes human-readable output for
  all commands. Is there a `--json` flag? If I want to build monitoring or
  alerting on top of this (and I will, because I have a dozen agents running),
  I need structured output. This should be a first-class concern, not an
  afterthought.

## 9. The `bench destroy` hazard

The design says `bench destroy` "permanently deletes a bench and all its data."
It also says it errors if a VM is attached. Good. But:

- Does it require confirmation? This deletes potentially hours of agent work.
  A `--force` or `--yes` flag for scripting, interactive confirmation by
  default.

- Does it check for unmerged workspaces? If there are workspaces with commits
  that have not been merged back to the source repo, destroying the bench loses
  that work permanently. The tool should warn about this. Loudly.

- What about archived benches? The design says archived benches delete
  artifacts but keep repos. If I destroy an archived bench, am I losing repo
  data that might be the only copy of agent work? Again: warn.

## 10. The reflink copy assumption

The design says to use `cp --reflink=auto` for repo copies. This is good for
btrfs. But:

- On non-btrfs filesystems, `--reflink=auto` silently falls back to a full
  copy. For large repos, this could be very slow and consume a lot of disk.
  The user should be warned if reflink is not available, because it
  fundamentally changes the performance and disk characteristics of the tool.

- On btrfs, reflink copies share blocks until written. But `jj git init
  --colocate` will write to the repo (updating the .jj directory, possibly
  rewriting pack files). How much of the reflink sharing survives the jj
  initialization? The design should set expectations about disk usage.

## 11. The `bench gc` gap

`bench gc` prunes unreferenced repo cache entries. But what about:

- Orphaned data directories (data dir exists but no corresponding TOML)
- Orphaned symlinks (symlink in `/var/lib/bench-mounts/` pointing at a
  destroyed bench)
- Stale TOML files (TOML references a VM that no longer exists as a systemd
  unit)

The design should either expand `bench gc` to cover these cases or have a
separate `bench fsck` or `bench doctor` command that checks for and reports
(and optionally repairs) all forms of inconsistency between the metadata
model and filesystem reality. This is not a nice-to-have. In any system with
this many moving parts -- TOML files, data directories, symlinks, systemd
units, git repos, jj repos -- inconsistency is not a question of *if* but
*when*. You need a tool that can diagnose and repair it.

## 12. What about disk space?

The design says: "There are no size limits or quotas." Fair enough -- this is a
single-host tool, not a multi-tenant platform. But:

- What happens when the disk fills up? An agent writing to `/bench/repos/` in
  the VM will get `ENOSPC`. Does the agent handle this? (Probably not -- it is
  outside the agent contract.) Does virtiofsd handle this gracefully? (It
  depends on the virtiofsd version and configuration.) Does jj handle this?
  (Partially -- git's pack operations can leave the repo in a corrupt state if
  they run out of space mid-operation.)

- The design should recommend monitoring disk usage and suggest what to do when
  space is low. `bench deactivate` clears ephemeral data. `bench archive`
  clears artifacts. `bench destroy` clears everything. These are the recovery
  mechanisms, and they should be called out as such.

## Summary

This is a thoughtful design that gets the big architecture right. The
separation of concerns is clean, the lifecycle model is reasonable, and the
host-side observability via jj is a genuinely good idea. But it has the
characteristic weakness of designs written by someone who is thinking about the
happy path: the failure modes are acknowledged but not fully worked through, the
concurrency model has a real hole (the VM lock), the integration surfaces
(systemd, virtiofsd, symlinks) are treated as reliable when they are not, and
the observability story stops at "you can query the current state" without
addressing "you can understand how you got here."

The specific things I would want addressed before implementation:

1. **Per-VM lock file** to prevent concurrent attachment of the same VM to
   different benches.
2. **Symlink verification** in `bench status` and `bench attach` to detect
   metadata/reality divergence.
3. **Structured logging** of all state-mutating operations.
4. **Explicit systemd error handling**: timeouts, unit state verification after
   start/stop, handling of units in transitional states.
5. **A `bench doctor` command** (or expanded `bench gc`) that detects and
   reports all forms of inconsistency.
6. **Machine-readable output** (`--json`) for all query commands.
7. **Atomic TOML writes** via write-to-temp-and-rename.
8. **Source repo locking** during `bench merge`, and a unique temporary remote
   name.
9. **Unmerged work warnings** before `bench destroy`.
10. **Activity timestamps** in metadata (attached_at, last_merge, etc.).

None of these are architectural changes. They are all implementation details
that the design should mandate. The architecture is sound; the failure handling
needs to be as carefully designed as the happy path.

This is a tool that will be used to manage real work by real agents on a real
machine. Treat every failure mode as something that *will* happen, not
something that *might* happen, and design the error reporting and recovery
accordingly. The measure of a tool is not what it does when everything works --
it is what it tells you when something breaks.

---

## Updates made to DESIGN.md

Several items from the priority list were addressed:

1. **Per-VM lock / global lock (item 1).** Adopted. A global lock file at
   `<bench-root>/.lock` is held for the duration of attach/detach operations.
   This prevents two concurrent `bench attach` calls from racing on the same
   VM. Per-bench `flock` on `meta/<bench-name>.toml` remains for single-bench
   state transitions.

2. **Symlink verification (item 2).** Partially addressed. VM attachment is
   now determined entirely by scanning symlinks in `/var/lib/bench-mounts/` --
   the `vm` field was removed from metadata. Symlinks are the single source of
   truth. `bench status` detects staleness by checking whether the symlinked
   VM's systemd unit is active. However, there is no `bench doctor` command
   that comprehensively audits all forms of inconsistency.

3. **Machine-readable output (item 6).** Adopted. All commands that produce
   output support `--format json`. The JSON schema mirrors human-readable
   output fields.

4. **Atomic TOML writes (item 7).** Not explicitly specified (write-to-temp-
   and-rename is not mentioned for TOML writes). Remains an implementation
   detail to address.

5. **Source repo locking during merge (item 8).** Partially addressed. The
   temporary remote name is now unique per invocation
   (`bench-merge-<bench-name>-<pid>`), preventing name collisions. However,
   there is no lock on the source repo itself to prevent concurrent rebases.

6. **Unmerged work warnings (item 9).** Adopted. `bench destroy` checks for
   unmerged workspaces and aborts with a warning unless `--force` is provided.

7. **Activity timestamps (item 10).** Adopted. Metadata now includes
   `last_active` (updated on activation) and `last_merged` (updated on
   successful merge). These enable queries like "benches inactive for more than
   a week."

8. **Error messages (item 5).** Adopted. The spec mandates that every error
   answers what happened, why, and what the user can do about it. Three example
   error messages are included showing the exact remediation commands.

9. **Merge behavior.** The target branch is not auto-advanced. The workspace
   is not auto-deleted. The result is left as a ref for user inspection. This
   addresses the "never advance the branch automatically" concern.

**Not yet addressed:**

- Structured logging of state-mutating operations (item 3)
- Explicit systemd error handling: timeouts, unit state verification, handling
  of units in transitional states (item 4)
- `bench doctor` command for comprehensive inconsistency detection (item 5
  partially)
- virtiofsd crash detection in `bench status`
- Crash recovery for the tool itself (intent log or similar)
