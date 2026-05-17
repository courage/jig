# Design Review: MicroVM Managed Benches

**Reviewer**: Jessie Frazelle
**Date**: 2026-05-17

---

Overall this is a well-structured design that makes smart choices about where to draw the host-guest boundary. The separation of `meta/` from `data/`, the use of virtiofs instead of 9p, and the decision to keep the NixOS config immutable are all good calls. But there are some things I want to dig into, because the devil here is in the systems-level details, and a few of the assumptions in this design need to be stress-tested harder.

## The Symlink Indirection Layer

The core architectural bet is that `/var/lib/bench-mounts/<vm-name>` is a symlink managed by the bench tool, and virtiofsd resolves it at startup. This is the linchpin of the whole "immutable NixOS config" approach, so let's be precise about what happens.

The Rust virtiofsd implementation does call `fs::canonicalize()` on the shared directory path, but the timing matters. Looking at the virtiofsd source (`sandbox.rs`), canonicalization happens during `get_mountinfo_prefix()` in chroot mode, not necessarily at the moment of pivot_root in namespace mode. In namespace sandbox mode (which is the default and what microvm.nix uses), virtiofsd calls `pivot_root(2)` to make the shared directory its root. The kernel's pivot_root resolves the path, so yes, the symlink gets followed. But here is the subtlety the design glosses over:

**The symlink is resolved once, at virtiofsd startup.** This is stated in the design ("virtiofsd resolves the symlink at startup"), which is correct. But the design then says "Swapping benches means updating the symlink and restarting the VM." This is the only correct approach, and I want to make sure everyone understands *why* -- you cannot swap a symlink while virtiofsd is running and have it take effect. After pivot_root, the daemon's root filesystem IS the target directory. The symlink is irrelevant at that point. The file descriptors virtiofsd holds are pinned to inodes in the original target. You must restart virtiofsd (and therefore the VM) to pick up the new target. The design gets this right, but it should be stated more forcefully that this is a hard constraint, not just a design choice. Anyone trying to optimize this later by "hot-swapping" the symlink will break things silently -- virtiofsd will continue serving the old directory.

There is also a race condition in the attach flow (steps 4-7). Between step 5 (update symlink) and step 6 (start VM), another process could modify the symlink. The design mentions `flock` on the TOML metadata file, but the symlink itself at `/var/lib/bench-mounts/<vm-name>` is not covered by that lock. You need either:

1. A lock file per VM in `/var/lib/bench-mounts/` (e.g., `/var/lib/bench-mounts/<vm-name>.lock`), or
2. An atomic symlink swap using `rename(2)` -- create a new symlink at a temp path and rename it over the old one.

Option 2 is the better approach. `ln -sf` is NOT atomic; it unlinks then creates. Use `symlink()` + `rename()` (or `renameat2` with `RENAME_NOREPLACE` for even more safety). This is a classic TOCTOU issue and in a system where you're managing compute resources, getting this wrong means attaching a VM to the wrong bench.

## The Host-Guest Boundary

The boundary is drawn at the right layer. Exposing only `data/<bench-name>/` via virtiofs and keeping `meta/` on the host is correct. virtiofsd's namespace sandbox (pivot_root into the shared dir) means the guest literally cannot see anything outside that subtree -- symlinks inside the shared tree that point outside it will result in ENOENT or EINVAL on the guest side. This is the security property you want.

However, the design says:

> Read-only vs. writable repos are distinguished by directory structure (`repos/readonly/` vs. `repos/writable/`), not by mount-level permissions.

This is a deliberate tradeoff and I get why it was made -- a single virtiofs mount is simpler than multiple mounts with different permissions. But it means an agent that ignores convention can write to `repos/readonly/`. The design acknowledges this: "accidental writes to a read-only repo are recoverable by re-creating the bench." That is fine for the current use case where agents are semi-trusted, but I want to flag that this is a policy enforcement gap. If you ever need actual isolation between agents (adversarial multi-tenancy), you will need separate virtiofs mounts with different permission flags, or a FUSE layer inside the guest that enforces read-only semantics on specific subtrees.

For the current design, a reasonable middle ground would be to `chmod -R a-w` the readonly repos on the host side before mounting. virtiofsd respects host filesystem permissions. The guest user would get EACCES on write attempts. It is not bulletproof (root in the guest can still write if virtiofsd runs without user-namespace remapping), but it is a cheap defense-in-depth measure.

## virtiofsd Security Model Deep-Dive

The design does not discuss what UID/GID mapping is in effect. This matters a lot. In the default virtiofsd configuration:

- virtiofsd runs as root on the host (it needs to create files with arbitrary UIDs)
- The guest sees files with the UIDs they have on the host
- If the guest runs as root (UID 0), it can create files owned by any UID on the host filesystem

With microvm.nix, the typical setup runs virtiofsd as root and the guest agent processes as a non-root user. But the design does not specify what UID the agent runs as inside the guest, or how that maps to host UIDs. If the agent runs as UID 1000 in the guest and virtiofsd uses no UID remapping, files created by the agent will be owned by UID 1000 on the host. That is probably fine if the host user (mike) is also UID 1000, but this is an implicit assumption that should be documented.

Consider also: if multiple agents run in the same VM (the design explicitly supports this via jj workspaces), they all share the same UID namespace. There is no per-agent isolation at the filesystem level inside the guest. If agent-1 writes to agent-2's workspace, nothing stops it. Again, this is fine for the current trust model, but the design should be explicit that intra-VM agent isolation is NOT a goal.

## Systemd Integration

The VM lifecycle management via `microvm@<vm-name>.service` and `systemctl start/stop` is clean. The design says the bench tool does not invoke virtiofsd directly, which is correct -- microvm.nix manages virtiofsd as a dependency of the VM service (`microvm-virtiofsd@<vm-name>.service`). This is the right layering.

But there is a failure mode that the design does not address: **what happens if virtiofsd crashes while the VM is running?** The guest's virtiofs mount will start returning EIO on every operation. The VM is still "running" from systemd's perspective, but the bench is effectively inaccessible. `bench status` checks for a running systemd unit, but it should also verify that virtiofsd is healthy. You could check for the virtiofsd socket existence, or query the virtiofsd service unit directly.

The detach flow (step 3: "Remove the symlink") is also worth examining. If you remove the symlink while virtiofsd is stopped, that is fine. But if systemd's `stop` in step 2 times out or fails, and you proceed to remove the symlink anyway, you might be pulling the rug out from under a still-running virtiofsd. The stop in step 2 should be a hard requirement, with the detach aborting if the stop fails. I see the "Stale attachments" section acknowledges this partially, but the primary detach path should not be lenient about stop failures.

A minor point on the systemd integration: the design says `microvm@<vm-name>.service` as the unit name pattern. Verify this matches the actual microvm.nix convention. Recent versions of microvm.nix use `microvm@<vm-name>.service` for the VM itself and `microvm-virtiofsd@<vm-name>.service` for the virtiofsd instances. The bench tool needs to know about both, or at least about the top-level unit that pulls in virtiofsd as a dependency.

## virtiofs Performance

The workload here -- git/jj repositories with many small files, metadata-heavy operations (stat, readdir, open/close cycles) -- is actually virtiofs's weak spot. virtiofs excels at sequential large-file I/O, especially with DAX. But git operations are brutally metadata-intensive. Every `git status` or `jj status` does thousands of stat() calls, readdir on deep trees, and reads many small packfile indexes.

Without DAX, every metadata operation is a FUSE request that goes through the virtio ring buffer: guest kernel -> virtio -> host virtiofsd -> host kernel -> response back through the same path. That is two context switches and a vring notification per operation, minimum. For a large repo, `git status` can easily issue 10,000+ stat calls. At ~5-10us per virtiofs round-trip (optimistic), that is 50-100ms of pure overhead on top of whatever the host filesystem would take.

The design should address:

1. **virtiofsd thread pool size**: The default is often 1 or a small number. For metadata-heavy workloads, increasing `microvm.virtiofsd.threadPoolSize` is essential. Multiple concurrent agents in the same VM will serialize on a single-threaded virtiofsd.

2. **DAX configuration**: Is DAX enabled? If so, what is the window size? For git repos, DAX helps with reading packfiles (large sequential reads) but does not help with metadata. The design should specify whether DAX is in scope and what the expected window size is.

3. **Guest caching policy**: virtiofs supports different caching modes (none, auto, always). For this workload where the host is the source of truth and writes from the guest should be immediately visible on the host, `cache=auto` (the default) is correct. But `cache=always` might be tempting for performance -- do not use it, because it breaks the real-time host-side observability that the design relies on ("The host sees all filesystem changes in real time").

The design's reliance on real-time host visibility of guest writes is correct with the default caching mode, but this assumption should be stated explicitly. If someone tunes the caching for performance without understanding this constraint, they will break `bench status` and `bench diff`.

## Filesystem Layout

The layout is well-thought-out. A few observations:

**btrfs reflink**: The design mentions `cp --reflink=auto` for repo copies. This is great for the initial copy, but be aware that as agents modify files, the reflinked extents get COW'd and you lose the space savings. For large repos with heavy modification, disk usage can approach 2x (original + bench copy). `bench status` reports disk usage, which is good, but consider whether `bench gc` should also offer a re-reflink operation -- copy the current state back over itself with reflink to reclaim shared extents where files have converged back to identical content.

**The `.cache/repos/` placement**: Putting the bare clone cache under the bench root is convenient but means it lives on the same filesystem as the benches. If the bench root is on a small btrfs volume sized for workspaces, the cache could eat into available space. Consider allowing the cache location to be configured separately, or document the space implications. A single large monorepo bare clone could be 10+ GB.

**The `ephemeral/` directory**: Cleared on deactivate, which is good. But is it also cleared on attach? If you deactivate a bench, then re-activate and attach to a different VM, stale ephemeral data from the previous VM session could confuse the new agent. I would recommend clearing ephemeral on attach as well, not just on deactivate.

**Atomicity of bench creation**: The design says creation is atomic -- if any step fails, the data directory is deleted. But step 2 involves potentially cloning large repos. If step 3 (jj init) fails after a 10GB clone, you delete the clone and the user has to redo it. Consider making the creation process idempotent instead of atomic: if a partial bench exists, `bench create` should be able to resume where it left off. The cache already provides this for remote repos, but local reflink copies would need to be re-done.

## The VM-Bench Binding Problem

The symlink indirection approach is not the only way to solve this. Let me lay out the alternatives and why the chosen approach is reasonable but not without drawbacks.

**Alternative 1: Regenerate NixOS config per attach.** This is what the design explicitly avoids. Rebuilding NixOS config for every bench swap means running `nixos-rebuild` or equivalent, which can take seconds to minutes depending on what needs to be rebuilt. For a system where you want to swap benches quickly, this is a non-starter. The design is right to reject this.

**Alternative 2: Multiple virtiofs mounts.** Instead of one mount at `/bench`, declare N virtiofs shares in the NixOS config and use them as a pool. The bench tool could assign benches to specific share slots. This is more complex but avoids the symlink layer entirely. Not worth it for the current design.

**Alternative 3: 9p instead of virtiofs.** 9p is simpler and does not require virtiofsd, but its performance is dramatically worse (2-5x slower for metadata operations, no DAX support). The design is right to use virtiofs.

**Alternative 4: Block device with filesystem.** Instead of virtiofs, create a disk image per bench, format it, copy files in, and attach as a virtio-blk device. This gives native filesystem performance in the guest but loses real-time host visibility -- the host cannot read the guest filesystem without mounting the image. This kills the entire `bench status`/`bench diff` workflow, which is one of the most valuable features of the design. virtiofs is the right choice here.

**Alternative 5: NBD or network filesystem.** NFS/CIFS between host and guest. Adds complexity, another daemon, network configuration. Not worth it when virtiofs exists for exactly this purpose.

The symlink approach is the pragmatic choice. My main concern is not the approach itself but the operational brittleness of symlinks in `/var/lib/`. If the bench tool crashes between updating the symlink and updating the metadata, you have inconsistent state. The design's stale attachment handling addresses this for the "VM crashed" case, but not for the "bench tool crashed mid-attach" case. Consider writing a journal/intent log: before starting the attach sequence, write an intent record, then execute the steps, then clear the intent. On startup, the bench tool can check for incomplete intents and either roll them forward or back.

## NixOS-Specific Concerns

The immutable NixOS config approach is elegant but has implications:

1. **Adding a new VM** requires a NixOS rebuild to declare the new `microvm.shares` entry with the fixed path. The design does not discuss how VMs are provisioned in the first place. If this is a rare operation (VMs are provisioned once and reused), fine. If you expect to dynamically spin up VMs, the NixOS rebuild becomes a bottleneck.

2. **virtiofsd configuration tuning** (thread pool size, inode file handles, etc.) is in the NixOS config. Changing these per-workload requires a rebuild. Consider whether any of these should be overridable at the microvm level without a full rebuild.

3. **The guest mount at `/bench`** is declared in the guest's NixOS config. If you want to change the mount options (e.g., add DAX, change cache policy), that is a guest rebuild. Document which mount options are in effect and how to change them.

4. **systemd unit dependencies**: The microvm.nix module creates a dependency chain: `microvm@<vm>.service` depends on `microvm-virtiofsd@<vm>.service`. The bench tool stops the top-level service, which should cascade to stopping virtiofsd. But verify the ordering on start: virtiofsd must be fully initialized (socket created and listening) before the VM starts, or the guest mount will fail. microvm.nix handles this, but it is worth verifying in your specific configuration.

## Concurrency and Locking

The design specifies `flock` on `meta/<bench-name>.toml` for concurrency control. This is reasonable for single-bench operations, but consider the multi-resource operations:

- `bench attach` needs to lock both the bench metadata AND the VM binding. Two concurrent `bench attach` calls for different benches to the same VM could race.
- The lock scope should be documented: is it the bench name, the VM name, or both?
- Consider a global lock for attach/detach operations, or a two-phase locking protocol that acquires locks on both the bench and the VM.

## Missing Pieces

A few things the design does not address that will matter in practice:

1. **Logging and audit trail.** When a bench was attached, to which VM, by whom, for how long. This is operationally essential for debugging "who was using vm-3 at 2am?"

2. **Resource limits.** No disk quotas, no CPU/memory limits mentioned. The `ephemeral/` directory in particular could fill a filesystem if an agent goes haywire. Consider at minimum a configurable size limit on ephemeral, enforced via btrfs qgroups if available.

3. **Backup and snapshot strategy.** btrfs subvolumes would enable instant snapshots of bench state. The design mentions btrfs for reflink but does not exploit snapshots. A `bench snapshot <name>` command could create a COW snapshot before risky operations.

4. **Signal handling in the CLI.** If `bench attach` is interrupted with SIGINT between steps 5 and 7, you have a dangling symlink with no metadata. The CLI should trap signals and clean up, or use the intent-log approach I mentioned earlier.

## Summary

This is a solid design that makes the right fundamental choices: virtiofs over alternatives, host-side metadata separation, immutable VM config with symlink indirection, jj for workspace isolation. The main areas to tighten up are:

- Make the symlink swap atomic (`symlink` + `rename`, not `ln -sf`)
- Add crash recovery for the attach/detach state machine (intent log or reconciliation on startup)
- Document the UID mapping assumptions
- Tune virtiofsd thread pool size for metadata-heavy git workloads
- Add a lock that covers the VM side of attach/detach, not just the bench side
- Specify the virtiofs caching mode and document why it must not be changed
- Clear ephemeral on attach, not just on deactivate

The design achieves its stated goal: decoupling persistent workspace state from ephemeral VM compute with minimal operational overhead. The virtiofs + symlink approach is pragmatic and avoids the NixOS rebuild tax. The main risks are operational (crash recovery, race conditions) rather than architectural.

---

## Updates made to DESIGN.md

Items addressed from this review:

1. **Atomic symlink swap.** Adopted. The spec now explicitly requires atomic
   symlink replacement via `symlink()` to a temp path + `rename()` over the
   target, avoiding the `ln -sf` TOCTOU issue.

2. **Lock covering the VM side of attach/detach.** Adopted. A global lock file
   at `<bench-root>/.lock` is acquired for the entire attach/detach sequence.
   This prevents two concurrent attaches from racing on the same VM across
   different benches.

3. **VM attachment not in metadata.** The `vm` field was removed from bench
   metadata. Symlinks at `/var/lib/bench-mounts/` are the single source of
   truth for which VM is attached to which bench. `bench status` and `bench
   list` determine attachment by scanning symlinks and matching targets to
   bench data directories.

4. **Stale attachment detection.** `bench status` detects staleness by checking
   whether the symlinked VM's systemd unit is active. `bench detach` handles
   stale symlinks gracefully (removes regardless of VM running state).

5. **virtiofsd not invoked directly.** The spec confirms the bench tool manages
   only the top-level `microvm@<vm-name>.service` unit. virtiofsd is managed by
   the microvm module as part of the VM's service dependencies.

**Not yet addressed:**

- **virtiofsd crash detection.** `bench status` does not check whether the
  virtiofsd service unit is healthy separately from the VM unit.
- **UID mapping assumptions.** Not documented.
- **virtiofsd thread pool size / performance tuning.** Not mentioned.
- **virtiofs caching mode documentation.** Not mentioned. The constraint that
  `cache=auto` must not be changed to `cache=always` (to preserve real-time
  host visibility) is not stated.
- **Clear ephemeral on attach.** Not adopted. `ephemeral/` is only cleared on
  shelve.
- **Signal handling / cleanup on SIGINT.** Not addressed.
- **Crash recovery / intent log.** Not addressed. The spec handles "VM fails
  to start" (remove symlink) but not "tool crashes mid-sequence."
- **chmod readonly repos.** Not adopted. The readonly distinction remains
  purely by directory convention, not host-side permissions.
- **Resource limits / btrfs qgroups on ephemeral.** Not addressed.
- **Backup/snapshot via btrfs subvolumes.** Not addressed (though `bench fork`
  provides a manual snapshot-like capability via reflink copy).
