# A review of the managed benches design

*A design review in the style of Dan Luu*

---

I have been reading the design spec for `bench`, a CLI tool that manages
persistent workspaces ("benches") attached to ephemeral microVMs for coding
agents. It is written in Rust with clap, targets a NixOS host running
microVMs via virtiofs, and uses jj for version control inside benches.

This is a thoughtful design that addresses a real problem. But having worked
with similar systems -- and having read a lot of postmortems from teams that
built analogous infrastructure -- I think there are places where the design's
assumptions about real-world usage will not hold up, where the specified
behavior will be harder to implement than it looks, and where the complexity
budget is being spent on the wrong things. Let me walk through these.

## The symlink-restart model is more fragile than it appears

The design says VMs are managed by NixOS microvm systemd units, and bench
swapping works by updating a symlink at `/var/lib/bench-mounts/<vm-name>` and
then restarting the VM's systemd unit. virtiofsd resolves the symlink at
startup, so the Nix configuration never changes.

This is clever. It avoids the cost of rebuilding NixOS configuration on every
bench swap. But it introduces a coupling that the spec treats as trivial and
that in practice will not be.

First: the spec says "Swapping benches means updating the symlink and
restarting the VM." But a VM restart is not free. Depending on the guest
image, boot time could be 2-30 seconds. If you are frequently swapping
benches (which the design seems to encourage -- the whole point is that
"workstreams can far outnumber VMs"), every swap incurs this cost. The spec
does not acknowledge this or provide any guidance on expected swap frequency.
Vagrant users will tell you that even a 10-second `vagrant reload` becomes
painful when you do it 20 times a day. The design should be explicit about
the expected ratio of benches to VMs and the expected swap cadence, because
this determines whether the restart cost is acceptable.

Second: systemd unit restarts are not atomic operations. Between "stop" and
"start" there is a window where the VM is down. If an agent is in the middle
of writing to the filesystem when the VM is stopped, you get partial writes.
The spec says ephemeral state is cleared on deactivate, but this is about
lifecycle transitions, not about the moment-to-moment risk of stopping a VM
that is actively doing work. The spec says "detach the VM first" before
deactivating, but what does detach do to a running agent? It stops the VM.
If the agent is mid-`git commit` or mid-`jj` operation, the backing store
could be in an inconsistent state.

The design should either (a) define a graceful shutdown protocol (signal the
agent, wait for quiescence, then stop), or (b) explicitly state that
ungraceful shutdown is acceptable and rely on jj/git's crash recovery. Option
(b) is probably fine -- git is designed to handle this -- but it should be
stated, not left as an implicit assumption.

Third: there is a race condition in the attach sequence. Steps 4-7 of
`bench attach` are: stop VM, update symlink, start VM, record metadata. If
the tool crashes between steps 6 and 7 (VM started successfully but metadata
not written), the VM is running with a bench that the metadata does not know
about. The stale attachment section acknowledges the reverse case (metadata
says attached but VM is not running) but not this one. You now have a running
VM serving a bench with no metadata record of the attachment. A subsequent
`bench attach` of another bench to that VM will pass validation (metadata
says the VM is free) and you will have two benches thinking they own the same
VM.

The fix is probably to write the metadata *before* starting the VM and clean
it up on failure, which is the opposite of what the spec says. Or use a
two-phase approach: write a tentative attachment record, start the VM, then
confirm the record. This is the kind of thing that seems pedantic in a design
review but produces real bugs in production when a `systemctl start` hangs
for 30 seconds and the user Ctrl-C's the tool.

## The flock strategy is underspecified in ways that matter

The spec says "Use file locks (`flock`) on `meta/<bench-name>.toml` to
prevent races on bench state transitions and VM attachment." This is one
sentence for what is actually a complex concurrency problem.

`flock` locks are advisory, not mandatory. Any process that does not
participate in the locking protocol can read and write the file freely. This
is fine if the only thing that ever touches these files is the `bench` tool
itself, but the design explicitly envisions users running `jj` commands
directly against bench repos, and there is nothing preventing a user from
editing a TOML file by hand.

More importantly, `flock` operates on a single file. The attach operation
involves coordination between two independent state atoms: the bench metadata
and the VM mount symlink. You cannot atomically lock both under a single
flock. If two concurrent `bench attach` commands try to attach different
benches to the same VM, they each lock their respective bench TOML file, see
that the VM is free (because the *other* bench's TOML does not mention it
yet), and both proceed. You need a VM-level lock too, or a global lock, or a
lock on the symlink path.

Vagrant solved this by putting a global lock file in `.vagrant.d`. Docker
Compose uses a project-level lock. Both have had bugs related to lock
contention and stale locks. The spec should define the lock granularity
explicitly and address what happens when a lock is held by a dead process
(flock handles this if the fd is closed, but if the process is killed between
acquiring the lock and releasing it, you can get orphaned state even though
the lock itself is released).

## Reflink copies: the happy path is great, the sad path is invisible

The design says repos are copied with `cp --reflink=auto`, which is a
sensible choice on btrfs. Reflink copies are essentially free in terms of
disk space (until pages diverge) and fast in terms of wall-clock time.

But `--reflink=auto` silently falls back to a full copy if the filesystem
does not support reflinks. This is the *entire point* of `auto` vs. `always`,
but it means that on ext4 or XFS (pre-reflink kernels), creating a bench
with a 2 GB repo will take minutes instead of milliseconds, and disk usage
will double. The spec says "Bench root may be on btrfs" (emphasis on "may"),
acknowledging that it might not be. But it does not warn users about the
performance cliff, does not provide any diagnostic output that tells you "hey,
this copy was a full copy, not a reflink," and does not suggest detecting the
filesystem type at `bench create` time and warning the user.

This is the kind of thing that works perfectly for the developer who designed
the tool (who has btrfs set up) and then surprises every other user. At
minimum, the tool should log whether a reflink copy was used or not. Ideally,
it should detect the filesystem and warn on first use if reflinks are not
available.

Relatedly: reflink copies share underlying extents. If you run `bench status`
and report disk usage, the numbers will be misleading. A 2 GB repo that was
reflinked will report as 2 GB via `stat` or `du`, but the actual disk
consumption is nearly zero. The spec says `bench status` reports "Disk usage
(repos, artifacts, ephemeral)" but does not say whether this is apparent size
or actual blocks consumed. On btrfs, `du --apparent-size` and `du` give very
different numbers. Compresion makes this even worse. The tool should use
`btrfs filesystem du` or `compsize` on btrfs, or at least note the
limitation.

## The merge workflow has a hidden complexity cliff

The `bench merge` command is the most complex operation in the spec and the
one I am most skeptical about. Let me walk through what it actually requires.

The spec says merge reads the source path from metadata, adds the bench copy
as a temporary git remote in the source repo, fetches workspace revisions,
applies a strategy (rebase/squash/merge), then removes the temporary remote.

This means the merge operation is a git-level operation against the source
repo, even though all the in-bench work uses jj. The spec says jj is
initialized with `jj git init --colocate`, which means jj and git share the
same backing store. But jj's revision model is not the same as git's. jj
revisions are not git commits until they are exported. The spec does not say
whether `bench merge` expects the agent to have run `jj git export` before
merge, or whether the merge command does this itself.

If the agent has not exported, the git repo inside the bench will not contain
the agent's jj revisions. The temporary remote fetch in step 4 will fetch
nothing useful. The merge command *must* either (a) run `jj git export` in
the bench copy before fetching, or (b) document that agents must export. The
spec does neither.

Furthermore, the spec says step 3 adds the bench copy as a temporary remote
in the source repo. But the source repo might be a plain git repo, not a jj
repo. So the merge command is doing git operations in the source repo and jj
operations in the bench copy. This is fine but it means the implementation
must carefully manage the boundary between jj and git. The spec glosses over
this by describing the operation at a high level ("rebase the fetched
revisions onto the tip of `<target-branch>`") without specifying which tool
performs each step.

The spec also says that if the rebase fails due to conflicts, "the bench
workspace is not deleted, allowing the user to resolve the issue." But how?
If the conflict is in the source repo's git state, the user has to go into
the source repo and resolve it with git. If the conflict is conceptual (the
agent's changes are incompatible with upstream), the user might want to send
the agent back to fix things -- but the bench copy is now stale relative to
upstream. There is no `bench update` or `bench sync` command that pulls new
upstream changes into a bench. The user would have to manually update the
bench copy, which defeats the purpose of the tool.

This merge workflow is essentially reinventing what `git format-patch` +
`git am`, or `git pull --rebase` from a local remote, already do. The spec
adds jj on top of this, which adds another layer of translation. Every step
in this pipeline is a place where the abstraction can leak. In my experience,
merge workflows that involve translating between VCS models (here, jj to git)
are the single biggest source of user confusion in tools like this. The spec
should have a worked example showing the exact sequence of jj and git
commands that `bench merge` executes, including the jj-to-git export step.

## jj workspace isolation is weaker than the spec implies

The spec says "Multiple agents may run concurrently within a single VM, each
operating in its own jj workspace. Workspaces are created dynamically on
demand." This is presented as providing isolation between agents.

jj workspaces share a single backing repo. This means they share the same
revision graph, the same operation log, and -- critically -- the same
working-copy locks. When two agents commit simultaneously, jj serializes
their operations through its operation log. This is correct but can be slow
under contention.

More subtly: jj's automatic working-copy snapshotting means that one agent's
`jj status` or `jj log` command will snapshot *its* working copy, but the
other agent's working copy is also visible as a working-copy revision in the
shared log. If agent A runs `jj log` and sees agent B's in-progress
(uncommitted) changes as a working-copy revision, this is confusing but not
harmful. However, if agent A runs `jj rebase` and the operation touches a
revision that agent B's workspace is tracking, agent B's next operation will
encounter a workspace conflict that requires resolution.

The spec says the host can query jj state to monitor progress. This is true
but reading jj state from the host while agents are writing to it from inside
the VM (via virtiofs) introduces the possibility of reading partial state.
jj's operation log is designed for local single-user access; concurrent
access from different filesystem namespaces (host vs. guest) is not something
I have seen tested. The jj documentation does not make guarantees about
concurrent access across virtiofs boundaries.

This is not a showstopper -- it will probably work in practice -- but the spec
should acknowledge it as a known risk rather than presenting workspace
isolation as a solved problem.

## Comparison to similar systems

### Vagrant

Vagrant faced many of the same problems: persistent project state decoupled
from ephemeral VMs, synced folders, multi-VM coordination. Some lessons:

1. **Vagrant gave up on synced folders being transparent.** The original
   vision was that you edit on the host and the VM sees changes instantly.
   In practice, filesystem notifications (inotify) do not work across VM
   boundaries, NFS had performance issues, and VirtualBox shared folders were
   slow. Vagrant eventually supported rsync-based syncing as an alternative.
   virtiofs is much better than any of these options, but the spec should
   still consider whether inotify events propagate correctly through virtiofs
   for tools that depend on them (e.g., file watchers in build tools).

2. **Vagrant's state machine was simpler** (running/stopped/suspended/
   not_created) and people still got confused. This design's three states
   (active/inactive/archived) map to storage policy rather than compute
   state, which is actually cleaner. But the interaction between lifecycle
   state and VM attachment creates a 2D state space (3 lifecycle states x
   attached/detached) with constraints (only active can be attached) that
   users will forget.

3. **Vagrant never solved the "getting work out" problem well.** People
   ended up using git push/pull through the guest or shared folders. This
   design's `bench merge` is more principled, but the complexity of the
   jj-to-git translation might push users toward the same workaround:
   just `git push` from inside the VM.

### Devcontainers

Devcontainers (VS Code, GitHub Codespaces) solved the "persistent workspace +
ephemeral compute" problem differently: the workspace *is* the container, and
persistence is handled by volume mounts or cloud storage. The key lesson:

1. **Devcontainers made the common case trivial** (open a repo, get a
   container) at the cost of making the uncommon case hard (multi-repo
   workspaces, custom networking). This design inverts that: it handles
   multi-repo and multi-agent cases well but makes the single-repo,
   single-agent case involve the same amount of ceremony. There is no
   "quick bench" for "I just want to throw this repo at an agent and see
   what happens."

2. **Lifecycle management in devcontainers is mostly automatic.** Containers
   are rebuilt when the config changes and destroyed when you are done. There
   is no manual archive/activate cycle. Users of this tool will forget to
   archive benches. They will forget to destroy them. The disk will fill up.
   The spec acknowledges this ("The user is responsible for deciding when to
   destroy old benches") but this is the kind of explicit non-decision that
   always comes back as a support burden.

### Nix shells / devenv / direnv

Nix-based development environments solve the "reproducible environment"
problem but not the "persistent workspace" problem. The relevant lesson:

1. **Nix shells are stateless by design.** Enter a shell, get your tools,
   exit, nothing persists. This design is the opposite: benches are all about
   persisting state. But Nix's approach to reproducibility is relevant --
   can you recreate a bench from its metadata? The spec says yes (re-create
   from the same command), but if the source repo has advanced since the bench
   was created, the recreated bench will be different. There is no pinning
   of source repo state. The metadata records a path, not a commit hash.

2. **Nix's garbage collector is automatic.** `nix-collect-garbage` removes
   unreferenced store paths. `bench gc` only prunes the repo cache, not
   archived benches or old data. A more aggressive GC story would prevent the
   inevitable "I have 200 archived benches and I'm out of disk space" support
   ticket.

## The "scan metadata" performance story has holes

The spec says `bench list` reads only the `meta/` directory, making it fast.
`bench search` searches only metadata. This is good for the common case.

But `bench list --verbose` "includes per-repo summaries: number of
workspaces, number of revisions beyond the initial state, and number of
changed files." This requires running jj commands against every writable repo
in every bench that matches the filter. If you have 50 active benches, each
with 2 repos, that is 100 `jj log` invocations. jj is not slow, but it is
not instant either -- each invocation involves reading the operation log,
snapshotting the working copy if needed, and rendering output. On a loaded
system with virtiofs contention, this could take tens of seconds.

The spec does not discuss caching this derived state. You could snapshot the
progress summary into the metadata file on each `bench status` call and use
cached values for `bench list --verbose`, updating lazily. Or you could run
the jj queries in parallel (which the spec does not mention). Or you could
accept that `--verbose` is slow and document it. But ignoring the performance
implications entirely is how you end up with a `list` command that takes 30
seconds and users who write shell scripts to avoid using it.

Similarly, `bench status` reports disk usage. On btrfs with reflinks, `du`
is slow (it has to walk the extent tree to report actual usage vs. apparent
size). For a large bench with many repos, this could take several seconds.
The spec does not say whether disk usage is computed eagerly (slow but
accurate) or cached (fast but stale).

## The atomicity guarantee of bench create is expensive

The spec says "Creation is atomic: if any step fails, the partially-created
data directory is deleted and the error is reported."

This is a good guarantee but it is expensive to implement correctly. Consider:
you are cloning a large remote repo (step 2). The clone takes 10 minutes.
It succeeds. Then jj init (step 3) fails for some reason (maybe jj is not
installed, maybe the repo has a corrupt object). Now you delete the
entire data directory, including the 10-minute clone. The user retries, and
the bare clone is cached, so the second clone is fast. But if the failure was
in a *local* repo reflink copy and the failing repo was the third of five
repos, you have deleted two successful reflink copies (which were instant)
along with the failed one.

The spec handles this correctly by scoping rollback to the data directory and
leaving the cache alone. But there is a subtlety: what if the metadata file
has already been written (step 6) when a late failure occurs? The spec says
metadata is written last, but what constitutes a "failure" at step 6? If the
TOML write itself fails (disk full?), you have a data directory with no
metadata. Is this detectable? Is it cleaned up?

The implementation should probably use a temporary directory for the data tree
and rename it into place as the last step, making the creation visible
atomically. This is a well-known pattern (write to temp, fsync, rename) but
the spec does not mention it.

## Missing: bench update / sync

This is the biggest functional gap I see. The spec describes a one-way flow:
source repo -> bench copy -> agent works -> merge back to source. But what
happens when the source repo advances while the bench exists?

Real scenario: you create a bench from your project's main branch. An agent
starts working. Meanwhile, a colleague merges a PR that changes the API the
agent is modifying. The agent finishes. You run `bench merge`. The rebase
fails because the agent's changes conflict with the merged PR.

The spec says to "resolve the issue" but provides no mechanism for updating
the bench copy with upstream changes. You cannot send the agent back to
fix conflicts because the agent's bench copy does not have the new upstream
changes. You would have to manually pull the changes into the bench copy
(which violates the "no git remotes in the bench" rule) or destroy the bench
and recreate it (losing the agent's work, unless you export it first).

Every tool in this space eventually adds a sync/update mechanism. Vagrant has
`vagrant rsync-back`. Devcontainers rebuild from updated images. Even `git
worktree` (which this is conceptually close to) lets you fetch from remotes.
The design should either add `bench sync` or explicitly explain why it is not
needed and what the user should do when upstream diverges.

## Missing: bench clone / fork

The spec has no way to create a bench from an existing bench. If you want to
try two different approaches to the same task, you have to create two benches
from scratch. A `bench clone <existing> <new-name>` that reflinks the
existing bench's data directory would be cheap (on btrfs) and useful. This
is analogous to `jj duplicate` or `git worktree add` -- the ability to
cheaply fork a line of work is one of the main advantages of a CoW
filesystem, and the design is already on btrfs. Not using this capability for
bench-level forking seems like a missed opportunity.

## The "readonly repo" convention is purely social

Repos in `repos/readonly/` are not actually read-only. The virtiofs share is
mounted read-write. The spec says "Read-only vs. writable repos are
distinguished by directory structure, not by mount-level permissions." The
spec acknowledges this: "Since repos in the bench are copies, not originals,
accidental writes to a read-only repo are recoverable by re-creating the
bench."

This is fine from a safety perspective -- nothing is lost if a read-only repo
is written to. But it means the readonly/writable distinction is purely a
signal to the agent, not an enforced constraint. An agent that ignores the
convention (because it has a bug, or because the prompt tells it to modify a
"reference" repo) will happily write to readonly repos. The host will not
know this happened until someone inspects the repo.

If you care about the distinction, bind-mount the readonly directory as a
separate read-only virtiofs share. If you do not care, remove the distinction
and simplify the directory layout. The current design is in a middle ground
that provides the appearance of a guarantee without the enforcement.

That said, I suspect the real answer is "we don't care enough to add another
virtiofs mount," and the directory convention is good enough for honest
agents. But the spec should state this explicitly rather than leaving the
reader to figure out that "readonly" is advisory.

## The agent contract has a bootstrapping problem

The spec defines what agents can rely on (paths, conventions) but does not
define how agents *discover* these things. The "Agent contract" section says
"Read the prompt at `/bench/prompt.md` to discover its task" and "Create its
own jj workspace using `jj workspace add`."

But who tells the agent to look at `/bench/prompt.md`? Something has to
invoke the agent with this convention. The spec says "Launching agents,
setting up terminal sessions, and orchestrating work are handled by separate
bootstrap tooling (outside the scope of this spec)." This is a reasonable
scope boundary, but it means the spec is defining the *contract* without
defining the *protocol*.

A concrete gap: the agent must create a jj workspace with `jj workspace add`
under `/bench/workspaces/<workspace-name>/`. This is a `jj` command that
takes a path and a workspace name. The agent must know which repo to create
the workspace for. If there are multiple writable repos, the agent must
create a workspace for each one it intends to modify. The spec does not say
how the agent discovers the list of writable repos (presumably by listing
`/bench/repos/writable/`), but it also does not say this. Every agent
implementer will have to reverse-engineer the expected behavior from the
directory layout.

## The TOML metadata format will need versioning

The spec defines the TOML format for bench metadata but does not include a
schema version. When the tool evolves (and it will -- every tool in this
space has added fields within the first six months), old metadata files will
be missing new required fields. The implementation will need to either:

1. Add a `schema_version` field now and handle migrations.
2. Treat all fields as optional and handle missing values gracefully.
3. Accept that upgrades require destroying and recreating all benches.

Option 2 is the most pragmatic for a young tool. But the spec should
acknowledge this explicitly, because the metadata format is a compatibility
surface that will outlive any individual version of the tool.

## bench gc is too conservative

`bench gc` prunes "unreferenced repo cache entries." This means it only
cleans up bare clones in `.cache/repos/` that are not referenced by any
existing bench. It does not touch bench data.

In practice, the biggest disk consumers will be bench data directories, not
the cache. Archived benches retain repos and workspaces indefinitely. An
aggressive GC mode that offers to destroy archived benches older than N days
(with a confirmation prompt) would be much more useful than cache pruning.

The spec also does not say what happens if a GC runs while a bench is being
created. If `bench create` is in the middle of cloning from a cached bare
repo, and a concurrent `bench gc` decides that cache entry is unreferenced
(because the bench's metadata has not been written yet), the GC could delete
the cache entry out from under the create. The flock strategy covers bench
metadata but not the cache directory. This is a real race condition.

## What the spec gets right

I have focused on gaps and risks because that is what is useful in a review,
but the design gets several things right that are worth calling out:

1. **Separating metadata from data** is the correct architectural choice. It
   enables fast listing and searching without traversing large directory
   trees. Many similar tools (including early Vagrant) made the mistake of
   putting metadata inside the project directory, which made global queries
   slow.

2. **The symlink indirection for virtiofs** is elegant. It avoids the cost of
   NixOS rebuilds, which is a real problem for frequently-swapped
   environments.

3. **Using jj for workspace isolation** is a good choice. jj's workspace
   model is genuinely better than git worktrees for this use case because
   workspaces share history without sharing working copies, and the operation
   log provides a built-in audit trail.

4. **The lifecycle state machine** is simple and maps cleanly to storage
   policy. The states are about what is preserved, not about what is running,
   which is a much more durable abstraction.

5. **Not automatically deleting anything** is a conservative choice that will
   prevent data loss. Users will complain about disk usage, but they will not
   lose work.

## Summary of recommendations

In rough priority order:

1. Add a `bench sync` or `bench update` command for pulling upstream changes
   into a bench copy. Without this, the merge workflow breaks down as soon as
   upstream advances.

2. Specify the exact jj and git commands that `bench merge` executes,
   including the jj-git export step. This is the most complex operation and
   the most likely to have bugs at the jj/git boundary.

3. Fix the attach race condition: write metadata before starting the VM, not
   after. Add VM-level locking in addition to bench-level locking.

4. Warn users when reflink copies fall back to full copies. Log the copy
   mode. Consider detecting the filesystem at bench creation time.

5. Add a schema version to the TOML format.

6. Consider `bench clone` for cheaply forking an existing bench.

7. Specify whether `bench list --verbose` jj queries run in parallel and
   whether results are cached.

8. Address what `bench gc` does about old archived benches, not just
   unreferenced cache entries.

9. Define a graceful shutdown protocol for VM detach, or explicitly state
   that ungraceful shutdown is acceptable and why.

10. Add a worked example showing the full lifecycle: create, attach, agent
    does work, review from host, merge back, destroy. This will flush out
    gaps in the spec more effectively than any review comment.

---

## Updates made to DESIGN.md

Items addressed from the recommendations list:

1. **`bench sync` added (item 1).** Adopted. `bench sync <bench-name>
   [--repo <repo-name>] [--branch <branch>]` pulls upstream changes from
   the source repo into the bench copy. Uses a temporary remote, fetches,
   updates the tracked branch bookmark. Does not auto-rebase agent workspaces.
   Safe to run while a VM is attached.

2. **Merge jj-git export step specified (item 2).** Partially addressed. A
   "Visibility requirement" paragraph explains that in colocated jj repos, jj
   automatically exports revisions to git on every operation. Only commits
   reflected in git refs are fetchable. If an agent has revisions not exported
   to git (non-colocated config), those changes are not included in the merge.
   The exact sequence of jj/git commands is not enumerated step-by-step but the
   boundary is documented.

3. **Attach race condition / VM-level locking (item 3).** Addressed via a
   global lock file (`<bench-root>/.lock`) held for the duration of
   attach/detach operations. Atomic symlink replacement (`symlink()` to temp +
   `rename()`) prevents TOCTOU on the symlink itself. The "write metadata
   before starting VM" suggestion was not adopted -- the spec still writes the
   symlink before starting the VM and removes it on failure.

4. **Schema version added (item 5).** Adopted. `schema = 1` field in the TOML
   metadata. Tool errors on unrecognized schema versions. Missing fields are
   treated as defaults for forward compatibility.

5. **`bench fork` added (item 6).** Adopted. `bench fork <existing> <new>`
   reflink-copies the data directory and creates new metadata. Near-instant on
   btrfs.

6. **`bench list --verbose` parallelism specified (item 7).** Adopted. The
   spec states jj queries run in parallel across repos and benches. It also
   notes that `--verbose` is slower than plain `bench list` and cost scales
   with matching benches.

**Not yet addressed:**

- **Reflink fallback warning (item 4).** `cp --reflink=auto` still silently
  falls back to full copy. No diagnostic output or filesystem detection.
- **Graceful shutdown protocol (item 9).** The spec does not state whether
  ungraceful shutdown is acceptable or define a quiescence signal.
- **Worked end-to-end example (item 10).** Not added.
- **jj concurrent access across virtiofs.** Not acknowledged as a risk.
- **`bench gc` for archived benches (item 8).** `bench gc` was removed
  entirely. Disk management is user-responsibility. No aggressive cleanup
  mechanism exists.
- **Disk usage reporting (apparent vs. actual on btrfs).** Not addressed.
