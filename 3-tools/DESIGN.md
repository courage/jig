# Three-tool jig system

## Motivation

The current design specifies a single `jig` CLI with 10 subcommands spanning
three distinct concerns: jig lifecycle management (create/destroy/merge/sync/fork),
content inspection (list/status), and VM binding (attach/detach). These concerns
have different failure modes, different operational cadences, and different
dependencies. Splitting them into three independent tools simplifies each tool,
makes the system easier to reason about, and enables independent development and
deployment of each component.

### Why split?

The monolithic design couples three things that change for different reasons:

1. **Lifecycle operations** (create, destroy, fork, merge, sync, shelve) are
   infrequent, heavy, and filesystem-intensive. They modify jig state. They
   depend on `jj`, `git`, and `cp --reflink`. They need per-jig locking.

2. **Content inspection** (list, status, and future indexing/search) is frequent,
   read-only, and latency-sensitive. It should never block on a lifecycle
   operation and never modify state. It depends on `jj` for repo queries but
   only reads metadata and repo state.

3. **VM binding** (attach, detach) is operationally distinct: it manages
   symlinks and systemd units. It depends on systemd, virtiofsd, and the mount
   directory — none of which the other concerns touch. It needs a global lock
   to enforce the one-VM-per-jig invariant, but this lock is unrelated to
   jig lifecycle locks.

These concerns interact through a shared contract (the directory layout and
metadata format), not through shared code paths. A `jig create` does not need
to know about VMs. A `jig attach` does not need to know about jj. A `jig
status` does not need to modify anything. The current monolith forces all three
into one binary, one lock strategy, and one failure domain.

Splitting also directly addresses reviewer feedback:

- **Rob Pike** argued the system does too much for what is fundamentally
  directory and symlink management. Three focused tools, each doing one thing,
  aligns with that critique.
- **Mitchell Hashimoto** wanted fewer commands per tool. Three tools of 3-4
  commands each is more digestible than one tool with 10.
- **Antirez** wanted simplicity — each tool becomes small enough to understand
  completely in isolation.
- **Bryan Cantrill** wanted clearer failure domains. Splitting isolates failures:
  a bug in VM management cannot corrupt jig metadata; a bug in the indexer
  cannot interfere with lifecycle operations.

### Why these three specifically?

The split follows the data-flow boundaries that already exist in the design:

```
jig (lifecycle)  ──writes──>  directory layout + metadata  <──reads──  jig-index (inspector)
                                        │
                                        │ symlinks
                                        ▼
                                vm-attach (VM binding)
```

- **jig** is the only writer of the directory layout and metadata.
- **jig-index** is a pure reader of the directory layout, metadata, and jj state.
- **vm-attach** manages the symlink layer that connects jigs to VMs. It reads
  metadata (to validate jig existence and state) but never writes it.

No component needs to call another. They share a filesystem contract, not an API.

## Shared contract

All three tools agree on the directory layout and metadata format defined in
the original design. This section summarizes the contract and clarifies
ownership.

### Directory layout (unchanged)

```
<jig-root>/
  meta/
    <jig-name>.toml          # owned by jig (lifecycle)
  data/
    <jig-name>/              # owned by jig (lifecycle)
      prompt.md
      repos/
        readonly/<repo-name>/
        writable/<repo-name>/
      artifacts/
      workspaces/<workspace-name>/
      ephemeral/
  .cache/
    repos/                     # owned by jig (lifecycle)
```

### Mount directory (unchanged)

```
/var/lib/jig-mounts/
  <vm-name>  ->  <jig-root>/data/<jig-name>/    # owned by vm-attach
```

### Metadata format (unchanged)

The `meta/<jig-name>.toml` file format is exactly as specified in the original
design. `schema = 1`, same fields, same semantics.

### Ownership rules

| Resource                           | Owner       | Others may  |
|------------------------------------|-------------|-------------|
| `meta/<jig-name>.toml`           | jig       | read        |
| `data/<jig-name>/`               | jig       | read        |
| `/var/lib/jig-mounts/<vm-name>`  | vm-attach   | read        |
| `<jig-root>/.cache/repos/`       | jig       | —           |

"Read" means the tool may open the file/directory and inspect its contents, but
must not modify it. This is a convention enforced by the tool implementations,
not by filesystem permissions.

### Configuration

All three tools read the same configuration file:

```toml
# ~/.config/jig/config.toml
root = "~/jigs"
mount_dir = "/var/lib/jig-mounts"
```

Same resolution order as the original design: flag > env var > config file >
default. The config file is shared because all three tools need `root` (to find
the jig directory layout) and `vm-attach` additionally needs `mount_dir`.

## Tool 1: jig (lifecycle)

Manages the creation, modification, and destruction of jig directory trees
and metadata.

### Commands

| Command                      | Description                                      |
|------------------------------|--------------------------------------------------|
| `jig create <name>`        | Create a new jig                               |
| `jig fork <name> <new>`    | Duplicate a jig (reflink copy)                 |
| `jig destroy <name>`       | Permanently delete a jig and all its data       |
| `jig shelve <name>`        | Shelve a jig (clears ephemeral/)                |
| `jig merge <name>`         | Rebase workspace changes into source repo         |
| `jig sync <name>`          | Pull upstream changes into jig repo copy        |

### Behavior

All behavior is identical to the original design for these commands, with one
change: **jig does not start or stop VMs**. The `jig shelve` and `jig
destroy` commands check for VM attachment (by reading symlinks in the mount
directory) and refuse to operate on an attached jig. But they do not call
systemctl or manage symlinks — that is vm-attach's job.

### Locking

Per-jig locking via `flock` on `meta/<jig-name>.toml`, exactly as in the
original design. No global lock is needed because jig does not manage
cross-jig invariants (the one-VM-per-jig invariant belongs to vm-attach).

### Dependencies

- `jj` (for workspace operations in merge/sync)
- `git` (for clone, remote, fetch operations)
- `cp` with `--reflink=auto` (for jig creation and forking)
- Filesystem access to `<jig-root>/`
- Read access to `/var/lib/jig-mounts/` (to check attachment status)

### What jig does NOT do

- Start, stop, or restart VMs
- Create or remove symlinks in the mount directory
- Index or query jig content beyond what merge/sync require
- Manage systemd units

## Tool 2: jig-index (content inspector)

Reads jig state and provides querying and monitoring capabilities. This tool
is strictly read-only — it never modifies jig state, metadata, symlinks, or
VM configuration.

### Commands

| Command                              | Description                                      |
|--------------------------------------|--------------------------------------------------|
| `jig-index list [<filter>]`        | List jigs with state and VM attachment         |
| `jig-index status <jig-name>`    | Show detailed jig status and repo paths         |

### Behavior

**`jig-index list`** reads `meta/*.toml` for jig metadata and scans
`/var/lib/jig-mounts/` for VM attachment. With `--verbose`, runs `jj log`
against each writable repo to compute revision counts. Supports `--state`
filtering and `--format json`.

**`jig-index status`** reads a single jig's metadata and data directory.
Reports lifecycle state, attached VM, repo paths, workspace details (revision
counts, changed files), and disk usage. Supports `--format json`.

Both commands produce identical output to the equivalent commands in the
original design. The only difference is the binary name.

### Why a separate tool?

Inspection is the most frequently used operation. It runs constantly during
agent development — checking progress, deciding what to merge, scanning for
stalled jigs. Making it a separate tool means:

1. **No lock contention.** Read-only operations never compete with lifecycle
   operations for locks. A `jig create` holding a per-jig flock cannot
   delay a `jig-index list`.

2. **Independent evolution.** Future features like full-text search across
   jig artifacts, structured indexing of jj history, change summarization,
   or a watch mode can be added to jig-index without touching the lifecycle
   or VM tools.

3. **Different deployment profile.** jig-index could run as a long-lived
   daemon with a cache, or be called from a TUI, or serve a web dashboard —
   none of which makes sense for the lifecycle tool.

4. **Safety.** A tool that cannot write cannot corrupt. The jig-index binary
   can be audited trivially: if it opens a file for writing, that is a bug.

### Locking

None. jig-index is read-only. It reads metadata files and jj repos without
holding any locks. It tolerates concurrent modifications by the jig tool
gracefully:

- If a metadata file is being written while jig-index reads it, the read
  gets either the old or new version (TOML writes are atomic via write-to-temp
  + rename).
- If a jig is being created or destroyed while jig-index lists, the jig
  may or may not appear in the listing. This is acceptable — the user will
  re-run the command.

### Dependencies

- `jj` (for querying repo state in status/verbose-list)
- Filesystem read access to `<jig-root>/`
- Filesystem read access to `/var/lib/jig-mounts/` (to report VM attachment)

### What jig-index does NOT do

- Create, modify, or delete jigs
- Manage VM attachment
- Write to any file
- Hold any locks

## Tool 3: vm-attach (VM binding)

Manages the binding between jigs and microVMs via symlinks and systemd unit
control.

### Commands

| Command                              | Description                                      |
|--------------------------------------|--------------------------------------------------|
| `vm-attach bind <jig-name> <vm>`   | Attach a VM to a jig                           |
| `vm-attach unbind <jig-name>`      | Detach VM from a jig                           |

### Behavior

**`vm-attach bind`** performs the attach sequence from the original design:
acquire global lock, validate jig exists and is active (reading metadata),
validate VM is not already bound, stop VM, atomic symlink swap, start VM,
release lock. If the jig is shelved, vm-attach does **not** activate it —
it errors and tells the user to run `jig shelve --undo` (or we add an
`activate` subcommand to jig). This keeps vm-attach from writing metadata
it does not own.

**`vm-attach unbind`** performs the detach sequence: acquire global lock,
find VM by scanning symlinks, stop VM, remove symlink, release lock. Also
accepts `--vm <vm-name>` to detach by VM name.

### Why separate?

VM binding is the most operationally sensitive operation in the system. It
controls systemd units, manages symlinks that virtiofsd resolves at startup, and
enforces the one-VM-per-jig constraint. Isolating it yields:

1. **Minimal privilege surface.** Only vm-attach needs to call `systemctl` and
   write to `/var/lib/jig-mounts/`. The other tools never touch systemd or
   the mount directory. If the system requires elevated privileges for these
   operations, only vm-attach needs them.

2. **Independent failure domain.** A bug in jig lifecycle code (e.g., a
   failed merge leaving temporary remotes) cannot affect VM state. A bug in
   vm-attach (e.g., failing to remove a symlink) cannot corrupt jig metadata.

3. **Clearer lock semantics.** vm-attach holds the global lock for cross-jig
   VM invariants. jig holds per-jig locks for metadata. These lock scopes
   never overlap, making deadlocks impossible by construction.

4. **Testability.** vm-attach can be tested against mock systemd and a temp
   mount directory without any jj, git, or jig creation infrastructure.

### Locking

Global lock via `flock` on `<jig-root>/.lock`, held only for the duration of
bind/unbind. This is the only tool that acquires the global lock.

### Dependencies

- `systemctl` (for starting/stopping microVM units)
- Filesystem access to `/var/lib/jig-mounts/` (symlink management)
- Read access to `<jig-root>/meta/` (to validate jig existence and state)
- Read access to `<jig-root>/data/` (to construct symlink targets)

### What vm-attach does NOT do

- Create, modify, or delete jigs
- Write jig metadata
- Query jj or git state
- Perform merges or syncs
- Change jig lifecycle state (shelved → active)

## Interaction patterns

The tools compose through the filesystem, not through function calls or IPC.
Here are the common workflows showing how they interact.

### Start a new workstream

```
jig create my-feature --repo /path/to/repo:rw --prompt task.md
vm-attach bind my-feature vm-1
```

jig creates the directory tree and metadata. vm-attach reads the metadata to
confirm the jig exists and is active, then creates the symlink and starts
the VM. No coordination beyond the shared filesystem.

### Check progress

```
jig-index list --verbose
jig-index status my-feature
```

jig-index reads metadata and jj state. Does not interfere with jig or
vm-attach in any way.

### Merge and move on

```
jig merge my-feature
vm-attach unbind my-feature
jig destroy my-feature
```

jig reads its own metadata to perform the merge. vm-attach removes the
symlink and stops the VM. jig reads symlinks to confirm no VM is attached,
then destroys the jig.

### Swap a VM between jigs

```
vm-attach unbind old-feature
vm-attach bind new-feature vm-1
```

Both operations go through vm-attach, which holds the global lock for the
duration of each. No jig lifecycle operations are involved.

### Fork and experiment

```
jig fork my-feature my-feature-v2
vm-attach unbind my-feature
vm-attach bind my-feature-v2 vm-1
```

jig forks the directory tree. vm-attach moves the VM. Independent operations,
no shared locks.

## Lifecycle state transitions

One area where the split requires a design decision: in the original design,
`jig attach` implicitly activates a shelved jig. With the split, vm-attach
does not own metadata and should not write to it. Two options:

**Option A: vm-attach refuses to bind to a shelved jig.** The user must
explicitly activate first:

```
jig activate my-feature    # new command, or "jig shelve --undo"
vm-attach bind my-feature vm-1
```

This is cleaner (vm-attach never touches metadata) but adds a step.

**Option B: jig provides an `activate` subcommand that vm-attach calls.**
vm-attach shells out to `jig activate` before binding. This preserves the
original UX but introduces a runtime dependency between tools.

**Recommendation: Option A.** An extra explicit command is a small cost for the
clarity of never having vm-attach write metadata. The error message from
vm-attach makes the required action obvious:

```
Error: Jig "my-feature" is shelved.
To activate it first, run: jig activate my-feature
```

This means jig gains one command:

| Command                      | Description                                      |
|------------------------------|--------------------------------------------------|
| `jig activate <name>`      | Activate a shelved jig                         |

This replaces the implicit activation that was previously embedded in the attach
sequence.

## What this split does NOT change

- **Directory layout**: Identical to original design.
- **Metadata format**: Identical to original design.
- **Agent contract**: Agents see the same `/jig/` mount and paths.
- **Merge/sync behavior**: Same git remote/fetch/rebase workflow.
- **Locking strategy**: Same flock approach, but with clearer ownership.
- **Error message style**: Same what/why/what-to-do format.
- **Configuration**: Same config file, same resolution order.
- **Shell completions**: Each tool provides its own via `clap_complete`.
- **`--format json`**: Supported by all tools that produce output.

## Requirements traceability

How the three-tool split addresses each category of reviewer concern:

### Failure isolation (Cantrill, Frazelle)

| Failure                        | Monolith impact          | Split impact                 |
|--------------------------------|--------------------------|------------------------------|
| Bug in merge code              | Could affect attach/list | Isolated to jig tool       |
| systemd timeout on VM start    | Blocks all jig ops     | Isolated to vm-attach        |
| Stale symlink after crash      | Unclear which code owns  | vm-attach owns all symlinks  |
| Corrupt metadata file          | All commands may fail    | jig-index degrades, vm-attach validates, jig owns repair |

### Operational simplicity (Pike, Antirez)

| Metric                         | Monolith      | Split                         |
|--------------------------------|---------------|-------------------------------|
| Commands per tool              | 10            | 7 + 2 + 2                     |
| Concepts per tool              | lifecycle + inspection + VMs | one concern each |
| Lock scopes                    | per-jig + global, mixed | per-jig in jig, global in vm-attach, none in jig-index |
| Privilege requirements         | systemctl everywhere | systemctl only in vm-attach   |

### Usability (Hashimoto)

Each tool is small enough that `--help` fits on one screen. Users learn the
tools incrementally: jig-index for monitoring, jig for lifecycle, vm-attach
when they need VMs.

## Open questions

1. **Naming**: `jig`, `jig-index`, and `vm-attach` are working names. Should
   they share a prefix (e.g., `jig`, `jig-index`, `jig-vm`) for
   discoverability? Or are distinct names better for clarity?

2. **Single binary with subcommand routing?** An alternative to three separate
   binaries is one binary that dispatches based on argv[0] (busybox style) or
   a top-level subcommand (`jig lifecycle create`, `jig index list`,
   `jig vm bind`). This gives a single install artifact while preserving
   logical separation.

3. **jig activate UX**: Is the extra command for activating a shelved jig
   acceptable, or should we reconsider Option B (vm-attach calls jig)?

4. **Future jig-index capabilities**: Should the design anticipate a daemon
   mode or watch mode for jig-index, or keep it as a simple CLI tool for now?
