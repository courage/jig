# MicroVM managed jigs

## Problem

Working inside an existing microVM is smooth enough, but starting work in a
VM, getting work out of a VM, and examining work in progress are all painful.
There are too many manual shell commands that have to be mediated by an agent
to be useful.

VMs are expensive resources. With only a handful available, they must be shared
across many concurrent workstreams. The jig abstraction decouples persistent
workspace state from ephemeral VM compute, so workstreams can far outnumber
VMs.

## Overview

A **jig** is a persistent directory tree on the VM host that holds
everything needed for a workstream: source repositories, agent prompts,
configuration, and output artifacts. A **microVM** is ephemeral compute that
can be attached to a jig on demand via virtiofs. When the VM detaches, the
jig retains all state on disk.

## Configuration

The jig tool reads configuration from `~/.config/jig/config.toml` (or
`$XDG_CONFIG_HOME/jig/config.toml` if set). Command-line flags override
config file values. Environment variables override the config file but are
overridden by flags.

```toml
# ~/.config/jig/config.toml
root = "~/jigs"                           # jig root directory
mount_dir = "/var/lib/jig-mounts"          # symlink directory for VM mounts
```

| Setting     | Flag           | Env var           | Default                    |
|-------------|----------------|-------------------|----------------------------|
| `root`      | `--root`       | `JIG_ROOT`      | `~/jigs`                |
| `mount_dir` | `--mount-dir`  | `JIG_MOUNT_DIR` | `/var/lib/jig-mounts`    |

Resolution order (highest priority first): flag > env var > config file >
default.

The config file is optional. If absent, defaults are used. The tool never
writes to the config file.

## Directory layout

All jigs live under the configured root directory (default: `~/jigs`).
The root may be on a dedicated btrfs volume to enable reflink copies.

The layout separates host-only metadata from VM-visible data. Metadata is
never mounted into a VM and cannot be read or modified by sandboxed agents.

```
<jig-root>/
  meta/
    <jig-name>.toml    # one file per jig -- host-only metadata
  data/
    <jig-name>/        # this subtree is mounted into the VM
      prompt.md          # agent task prompt
      repos/
        readonly/        # repos agents must not modify
          <repo-name>/
        writable/        # repos agents work in
          <repo-name>/
      artifacts/         # output artifacts produced by agents
  .cache/
    repos/               # shared bare clone cache (by URL hash)
```

The `meta/` directory is a flat set of TOML files, one per jig. This makes
it fast to scan, filter, and search across all jigs without traversing into
data directories. `jig list` reads only this directory.

The `data/<jig-name>/` subtree is what gets mounted into the VM at `/jig`.
It contains only files the agents need to access.

The host-side path to a file in a writable repo is deep (e.g.,
`~/jigs/data/my-jig/repos/writable/my-project/src/main.rs`). This is a
deliberate trade-off: the structure makes the layout self-documenting and
enables the jig tool to reason about repos mechanically. `jig status`
prints full repo paths for easy copy-paste, and shell completions mitigate
the typing cost.

### meta/\<jig-name\>.toml

```toml
schema = 2                 # metadata schema version
[jig]
name = "my-feature"
description = "fix auth token refresh bug in session middleware"
created = "2026-05-16T..."
last_active = "2026-05-16T..."   # last time the jig was (re)activated
last_merged = "2026-05-17T..."   # last successful jig merge (optional)

[[repos]]
name = "my-project"
source = "/home/mike/repos/my-project"  # local path or remote URL
writable = true

[[repos]]
name = "reference-docs"
source = "https://github.com/org/docs.git"
writable = false
```

The top-level `schema` field is a version number for the metadata format.
The current schema version is `2`. When the tool reads a TOML file with a
schema version higher than it supports, it errors rather than silently
misinterpreting fields. When adding new fields in future versions, the tool
treats missing fields as having their default values, so older metadata files
remain readable without migration. The tool stamps the current schema on
every write, so a jig stored under an older schema is upgraded the first time
its metadata is rewritten (e.g. by `merge` or `fork`).

All fields are required except `description`, `last_active`, and
`last_merged` (all optional). `description` is a short one-line
human-readable summary of the jig's purpose, used by `jig list`.
`last_active` is set on creation and refreshed when a jig is forked or has a
VM attached. `last_merged` is updated on each successful `jig merge`. These
timestamps enable queries like "jigs inactive for more than a week" for
cleanup decisions.

Schema 1 also carried a `state = "active"` field. A jig only ever had the
single `active` state, so the field carried no information and was removed in
schema 2; it is ignored when reading a schema-1 file. Because schema 1 made
`state` required, a pre-schema-2 binary cannot read schema-2 metadata — hence
the version bump, which makes such a binary reject it cleanly rather than fail
on the missing field.

`source` may be either a local absolute path or a URL. When a URL is
provided, the tool clones the repo on jig creation and caches the bare
clone under `<jig-root>/.cache/repos/` keyed by a hash of the URL for
reuse across jigs.

VM attachment is **not** recorded in metadata. The symlinks at
`/var/lib/jig-mounts/` are the single source of truth for which VM is
attached to which jig. See "VM attachment" below.

### prompt.md

Lives inside the data directory at `data/<jig-name>/prompt.md` so agents in
the VM can read it. Follow-up prompts generated by agents during execution are
stored alongside it as `prompt-followup-<n>.md`.

## Jig lifecycle

A jig exists from creation until it is destroyed; there are no intermediate
lifecycle states. Destroying a jig that has a VM attached is an error — detach the VM first.
(Attachment is determined by checking symlinks, not metadata.)

## VM attachment

A jig is exposed to a VM as a virtiofs share. The host sees all filesystem
changes in real time, which enables host-side monitoring of agent progress.

### Architecture

Guest VMs have a static configuration that doesn't need to be regenerated when
jigs are swapped. Instead,each VM's virtiofs source is declared as a
fixed host path:

```
/var/lib/jig-mounts/<vm-name>     # symlink managed by jig tool
```

The jig tool manages this symlink to point at the active jig's data
directory (`<jig-root>/data/<jig-name>/`). Swapping jigs means updating
the symlink and restarting the VM. virtiofsd resolves the symlink at startup.

The guest VM configuration mounts the virtiofs share at `/jig` on boot.
The guest does not need to know which jig is attached.

### Constraints

- A jig may have at most one VM attached at a time.
- A VM may serve exactly one jig at a time.
- Attaching a VM to a jig that is already attached to a different VM is an
  error. Detach first.

### What the VM sees

```
/jig/
  prompt.md
  repos/
    readonly/
    writable/
  artifacts/
```

No host metadata is visible inside the VM. The entire share is mounted
read-write. Read-only vs. writable repos are distinguished by directory
structure (`repos/readonly/` vs. `repos/writable/`), not by mount-level
permissions. Since repos in the jig are copies, not originals, accidental
writes to a read-only repo are recoverable by re-creating the jig.

## Agent workspaces

Each writable repo is a single colocated jj repository (the backing repo). An
agent normally works directly in that repo's default workspace.

When multiple agents run concurrently in one VM and need isolated working
copies, an agent may create its own additional jj workspace with `jj workspace
add <path>`, choosing the path itself (jig does not pre-create a workspaces
directory). All such workspaces share the backing repo's revision history. A
suggested naming convention is `<repo-name>-<agent-id>` (e.g.,
`my-project-agent-1`).

From the host, the backing repo is always visible and can be queried with `jj`
to see all workspace state, revision history, and diffs without entering the
VM. `jig status` and `jig list --verbose` report the workspace count via `jj
workspace list`.

## Agent contract

The jig tool's responsibility ends at placing files in the correct layout.
Launching agents, setting up terminal sessions, and orchestrating work are
handled by separate bootstrap tooling (outside the scope of this spec). The
contract below defines what agents can rely on and what they are responsible
for.

### Paths available to the agent

| Path                        | Contents                                    |
|-----------------------------|---------------------------------------------|
| `/jig/prompt.md`          | The task description (read-only by convention) |
| `/jig/repos/writable/`   | Repos the agent may modify                  |
| `/jig/repos/readonly/`   | Reference repos (read-only by convention)   |
| `/jig/artifacts/`         | Output artifacts the agent produces         |

These paths are stable across all jigs. An agent does not need to know
which jig it is in or which VM it is running on.

`prompt.md` is a copy placed by `jig create`; the original remains wherever
the user authored it. The mount is read-write so the file is technically
modifiable by the agent, but this is harmless — it is a copy, and re-creating
the jig restores it. Agents should treat it as read-only.

### Agent responsibilities

- **Read the prompt** at `/jig/prompt.md` to discover its task.
- **Discover repos** by listing `/jig/repos/writable/` (repos to modify)
  and `/jig/repos/readonly/` (reference material). The prompt should
  indicate which repos are relevant to the task, but the directory listing
  is the definitive source.
- **Work in the colocated jj repo** under `/jig/repos/writable/<repo-name>/`.
  If concurrent agents need isolated working copies, an agent may create an
  additional workspace with `jj workspace add <path>`, choosing the path
  itself (a suggested name is `<repo-name>-<agent-id>`).
- **Commit work to the jj repo.** Progress is only visible to the host if
  it is committed. The host measures progress by inspecting jj revisions;
  uncommitted working-copy changes are not observable from outside the VM.
- **Write output artifacts** to `/jig/artifacts/` if the task produces
  deliverables beyond code changes.

### What agents must not assume

- No network access (VMs may be air-gapped).
- No git remotes in the repo (they are stripped at jig creation).
- No knowledge of the host filesystem layout.
- No other agent is or isn't running concurrently (the workspace provides
  isolation regardless).

### Out of scope

The jig tool does not track whether an agent is running, finished, or
failed. It has no concept of task completion. Detecting agent status,
signaling completion, and orchestrating retries are the responsibility of a
higher-level orchestration layer (outside the scope of this spec). The jig
tool measures *progress* (via jj revision history) but not *outcome*.

## Creating a jig

```
jig create <name> \
  --description "fix auth token refresh bug in session middleware" \
  --repo /path/to/local/repo:rw \
  --repo https://github.com/org/docs.git:ro \
  --prompt prompt.md
```

The `--repo` flag syntax is `<source>:<mode>` where mode is `rw` or `ro`,
with an optional third field for an explicit name: `<source>:<mode>:<name>`.

**Parsing rules**: The flag value is split from the **right** on `:`. The
rightmost segment is checked first — if it is `rw` or `ro`, the value is
parsed as `<source>:<mode>`. If it is not a known mode, the two rightmost
segments are checked as `<mode>:<name>`. This means colons in the source
(URLs, Windows paths) are unambiguous: the scheme colon in
`https://github.com/...` is never the mode delimiter because `//github.com/...`
is not a valid mode. If parsing fails (e.g., no valid mode found), the command
errors with the expected syntax.

The repo name is derived from the last path component of the source (stripping
any `.git` suffix): `/home/mike/repos/my-project` becomes `my-project`,
`https://github.com/org/docs.git` becomes `docs`. If two repos would produce
the same name, creation fails with an error listing the collision and
suggesting the `<source>:<mode>:<name>` syntax to disambiguate.

Steps performed by `jig create`:
1. Create the data directory tree at `<jig-root>/data/<name>/`.
2. For each repo:
   - If local path: create a reflink copy (`cp --reflink=auto`) into
     `data/<name>/repos/writable/<repo-name>/` or
     `data/<name>/repos/readonly/<repo-name>/` based on the `:rw`/`:ro` flag.
   - If remote URL: check the repo cache. If not cached, `git clone --bare`
     into the cache. Then create a local clone from the cache into the
     appropriate `repos/writable/` or `repos/readonly/` subdirectory.
3. For writable repos, initialize a jj repo (`jj git init --colocate`) if not
   already present. jj is optional: if it is not installed the colocation step
   is skipped (logged, not fatal) and a usable plain-git repo is left in place.
4. Remove any git remotes from the jig copy. The jig copy must not contain
   references to host paths or upstream URLs — the source relationship is
   recorded only in jig metadata (`meta/<name>.toml`), never in the repo's
   git config. This prevents leaking host filesystem information into the VM
   and avoids dangling remote references that don't resolve inside the guest.
5. Copy the prompt file into the jig as `data/<name>/prompt.md`.
6. Write `meta/<name>.toml`.

Creation is atomic: if any step fails, the partially-created data directory is
deleted and the error is reported. The repo cache is not affected by rollback
(it is shared infrastructure, not part of the jig). The user retries with
the same command; cached repos make subsequent attempts fast.

## Forking a jig

```
jig fork <existing-name> <new-name> [--description "..."]
```

Creates an independent copy of an existing jig. This is useful for trying
multiple approaches from the same starting point without re-running expensive
setup or losing agent progress.

Steps:
1. Validate: `<existing-name>` exists.
2. Create `data/<new-name>/` as a reflink copy of `data/<existing-name>/`
   (`cp --reflink=auto -a`). This is near-instant on btrfs and preserves all
   repo state, workspaces, artifacts, and prompts.
3. Copy `meta/<existing-name>.toml` to `meta/<new-name>.toml`. Update the
   `name` field to `<new-name>`, set `description` if `--description` was
   provided (otherwise inherit from source), and refresh `last_active`.
4. Source repo references in metadata are preserved — the fork tracks the same
   upstream repos as the original.

Forking is a host-side filesystem operation on the data directory. It is safe
regardless of whether the source jig has a VM attached — the VM's virtiofs
share is unaffected because the fork creates a new directory, not modifying the
original.

If `<new-name>` already exists, the command fails with an error. Forking is
atomic: if the copy fails partway through, the partially-created data directory
and metadata file are cleaned up.

## Destroying a jig

```
jig destroy <jig-name> [--force]
```

Permanently deletes a jig's data directory and metadata file. This is
irreversible.

Steps:
1. Validate: no VM is attached to this jig (check symlinks). If one is,
   error — detach first.
2. Check for unmerged work: for each writable repo, list work in the jig copy
   that is not reachable from the source repo, and abort unless `--force` is
   provided. For a colocated repo this protects all committed jj work, not just
   what is reflected in git refs, and strictly refuses when a non-primary jj
   workspace cannot be verified. See "Visibility boundary for destroy" below for
   exactly what is and isn't visible.
3. Delete `<jig-root>/data/<jig-name>/`.
4. Delete `<jig-root>/meta/<jig-name>.toml`.

With `--force`, step 2 is skipped entirely. Without `--force`, the user must
explicitly acknowledge data loss when unmerged work exists.

### Visibility boundary for destroy

Because `destroy` is irreversible, its unmerged-work check is deliberately
*more* conservative than merge's. Merge operates at the git level and can only
fast-forward a named branch, so it sees only bookmarked work; an unbookmarked
revision is not mergeable because there is no ref to advance to. Destroy must
not inherit that blind spot: a commit the agent made without advancing a
bookmark is still real, irreplaceable work, and discarding it silently is the
worst possible outcome. So destroy protects **all committed jj work, bookmarked
or not**.

How the check is run depends on whether jj is colocated and available:

- **Plain-git repo** (no `.jj/`): compare git branches — list commits reachable
  from the jig's local branches but not from the source
  (`git log --branches --not --remotes=<source>`).
- **Colocated repo, jj available**: query jj directly. The source is fetched
  through a temporary jj-managed remote (`jj git remote add` / `jj git fetch`),
  then the check lists commits reachable from any visible head that are not in
  the ancestry of any source bookmark and are not *blank*
  (`::visible_heads() ~ ::remote_bookmarks(remote=exact:"<source>") ~ (empty() & description(exact:""))`).
  A *blank* commit — empty tree **and** no description — is the trivial fresh
  working copy jj stacks on top; everything else is guarded. Excluding only
  blank commits (rather than every `empty()` commit) matters because jj records
  a commit's *description* the instant `jj describe` runs, while file edits are
  recorded only on snapshot: a described change whose edits are not yet
  snapshotted reads as `empty()` but is real work, and a bare `~ empty()` would
  drop it. This sees committed-but-unbookmarked work and uncommitted
  working-copy changes (which jj auto-commits), neither of which the git-only
  check can see. The revset is deliberately config-independent — it does **not**
  use `mutable()`, because `mutable()` is driven by the host's
  `immutable_heads()` config and an overly-broad setting would shrink it and let
  this irreversible gate under-report. The remote is removed with `jj git remote
  remove`, which also forgets the fetched remote-tracking bookmarks, so the
  check leaves no residue in jj's view. `jj git export` is run first and doubles
  as the availability probe.
- **Colocated repo, jj unavailable** (jj not installed, or `jj git export`
  failed): the git-only view may look clean while unbookmarked or uncommitted
  jj work is present, and there is no way to verify from the host. Destroy is
  blocked. The `.jj/` directory is detectable without the jj binary, so this
  decision does not itself require jj.

**Multi-workspace backstop.** The revset above sees each workspace's *recorded*
working-copy commit, but jj only snapshots the workspace a command is invoked
from, and the repo stores no workspace filesystem paths (each workspace's
`.jj/repo` points *at* the shared store, not the reverse). Destroy runs jj from
the primary workspace, so it cannot reach into any *other* workspace to snapshot
it, and un-snapshotted on-disk edits there are invisible — that workspace's
recorded `@` may read as blank while real work sits in its working tree. Because
this gate is irreversible, destroy is **strict**: if any writable colocated repo
has a workspace other than the primary one, destroy refuses unless `--force` is
given, naming the workspaces it cannot verify. The user resolves it by saving
any wanted work and removing the extra workspaces (`jj workspace forget <name>`),
or by forcing. (A non-primary workspace whose work *is* recorded — described or
snapshotted — is already reported as concrete unmerged work by the revset above,
which takes precedence; the workspace backstop covers only the un-snapshotted,
undescribed case.)

In every blocked case the user can use `--force` to override and accept the
data loss.

Note the asymmetry this creates with merge: an agent that commits without
advancing a bookmark will find `jig merge` a no-op (nothing to fast-forward)
*and* `jig destroy` refused — surfacing the forgotten bookmark instead of
silently dropping the work. Bookmarking remains the contract for getting work
*out* via merge; destroy's job is only to refuse to lose it.

If the source repo no longer exists at its recorded path, the destroy is
blocked (cannot verify merge status, and the jig may be the only copy of the
work). The user can use `--force` to override.

The check compares all local branches against all source branches in a single
`git rev-list --branches --not --remotes=<source>` invocation. This correctly
handles out-of-band merges (cherry-picks, manual pushes) because it checks
commit reachability, not tool metadata.

## Attaching a VM

```
jig attach <jig-name> <vm-name>
```

Steps:
1. Acquire the global attach/detach lock (see "Concurrency" below).
2. Validate: the jig exists.
3. Validate: the VM is not currently attached to a jig (check whether a
   symlink exists at `/var/lib/jig-mounts/<vm-name>` and points to a valid
   jig data directory). If it is attached, error with a message naming the
   current jig.
4. Validate: no other VM is already attached to this jig (scan all symlinks
   in `/var/lib/jig-mounts/` to check none point at this jig's data
   directory). If one is, error.
5. Run the configured *stop* command for `<vm-name>` (see "VMM command
   contract" below).
6. Create the symlink at `/var/lib/jig-mounts/<vm-name>` pointing to
   `<jig-root>/data/<jig-name>/`. Use atomic symlink replacement
   (`symlink()` to a temp path + `rename()` over the target) to avoid a
   window where the path is absent.
7. Run the configured *start* command for `<vm-name>`. virtiofsd resolves
   the symlink and serves the jig's data directory. The guest auto-mounts it
   at `/jig` on boot.
8. Release the lock.

If step 7 fails (VM fails to start), the symlink is removed and the error is
reported. The jig remains active with no VM attached.

```
jig detach <jig-name>
```

Steps:
1. Acquire the global attach/detach lock.
2. Find the VM attached to this jig by scanning symlinks in
   `/var/lib/jig-mounts/` for one that points at this jig's data
   directory. If none found, error.
3. Run the configured *stop* command for `<vm-name>`.
4. Remove the symlink at `/var/lib/jig-mounts/<vm-name>`.
5. Release the lock. Jig remains in its current lifecycle state.

`jig detach` also accepts `--vm <vm-name>` to detach by VM name instead of
jig name. This is useful when the user's intent is "free up this VM" rather
than "disconnect this jig."

### Stale attachments

If a VM crashes or is stopped externally, the symlink remains but the VM is
not running. `jig detach` handles this gracefully: it removes the symlink
regardless of whether the VM is actually running. `jig status` detects
staleness by running the configured *status* command for the symlinked VM
and inspecting the reported run state (see "VMM command contract").

### VMM command contract

jig couples to the virtual machine manager through exactly three commands,
configured under the `[vmm]` table in `config.toml`. This is the complete,
normative interface between jig and any VMM; the systemd/`microvm@` command
set is merely the default instance.

Each command is an argument vector. The token `{vm}` is replaced with the VM
name in every argument, and the command is executed directly (no shell), so
VM names are never subject to word splitting or shell interpretation. stdin
is connected to `/dev/null`. `{vm}` must appear in at least one argument of
each command, or the configuration is rejected at load time.

- **start(vm)** — bring the VM up. A non-zero exit fails the operation
  (`VmStartFailed`). On success, jig polls *status* up to 5 times at 1s
  intervals until the VM reports `Active`; if it does not, jig returns
  `VmStartFailed` and rolls back the symlink. A 30s execution timeout applies.
- **stop(vm)** — bring the VM down. Must be idempotent (succeed when the VM
  is already stopped). On success, jig polls *status* until the VM is no
  longer `Active`; if it remains active after 5 tries, jig logs a warning and
  proceeds. A 30s execution timeout applies. `attach` ignores a `stop`
  failure (the pre-attach stop is best-effort); `detach` propagates it.
- **status(vm)** — report the VM's run state. The **exit code is ignored**
  (systemd's `is-active` exits non-zero for inactive/failed units). jig reads
  the trimmed first line of **stdout** and maps it to a tri-state:
  - `active` → `Active`
  - `failed` → `Failed`
  - any other value, including empty output → `Inactive`

The `Failed` vs `Inactive` distinction is what lets `jig status` and `jig
doctor` report a crashed VM differently from a cleanly stopped one. A custom
VMM's *status* command must therefore emit `active`/`failed` to surface those
states; anything else is treated as stopped.

The default command set, reproducing jig's historical behavior:

```toml
[vmm]
start  = ["systemctl", "start",     "microvm@{vm}.service"]
stop   = ["systemctl", "stop",      "microvm@{vm}.service"]
status = ["systemctl", "is-active", "microvm@{vm}.service"]
```

## Reviewing and merging code

### Host-side inspection

`jig status` prints the path to each writable repo in the jig. The user
runs `jj diff`, `jj log`, or any other jj command directly against those
paths on the host filesystem. Any jj-compatible diff tool can be used (e.g.,
`jj diff --tool difftastic`, `jj diff --tool meld`). No wrapper commands are
needed — the repos are ordinary directories accessible from the host at all
times.

### Merging changes back to source

```
jig merge <jig-name> [--repo <repo-name>] \
  [--branch <target-branch>] [--dry-run]
```

This exports a writable repo's committed work back to the source repository on
the host. It is the single mechanism for getting agent work out of a jig and
into the upstream repo. The command operates entirely on the host, on the
repo's backing jj/git history (not on any individual jj workspace).

`--repo` is optional when unambiguous. If the jig has exactly one writable
repo, it is used automatically. When multiple writable repos exist, the flag
is required and the command errors with a list of available repos if it is
omitted.

Merge is **fast-forward-only**, and classifies the relationship between the
source repo's `<target-branch>` (default: `main`) and the jig copy's fetched
`<target-branch>` into four outcomes:

- **Unborn branch** — the source repo has no `<target-branch>` ref at all (an
  empty source repo, where `main` is unborn). An unborn branch is an ancestor of
  everything, so this is a degenerate fast-forward: a real merge creates the
  branch at the fetched head; a dry run reports what *would* be created. This
  case must be detected before the ancestry checks below, because
  `git merge-base --is-ancestor` fails against a missing ref in *both*
  directions and would otherwise be misread as divergence.
- **Already up to date** — the fetched head is an ancestor of (or equal to) the
  source branch, so the source already contains the jig's work. Nothing is
  merged and no ref moves. This covers re-merging a jig and merging after the
  source has advanced past the jig; both report "already up to date" rather than
  being misread as divergence. The message is identical for a real merge and a
  dry run.
- **Fast-forward** — the source branch is a strict ancestor of the fetched head,
  so there are new commits. A real merge advances the source branch ref to the
  fetched head; a dry run reports what *would* be merged.
- **Diverged** — neither tip is an ancestor of the other. Merge does **not**
  rebase or create a merge commit. A real merge refuses, modifies nothing, and
  **exits non-zero**, printing a hint that names both repo paths (for a manual
  merge) and suggests running `jig sync <jig> [--repo <repo>]` to pull the
  source's commits into the jig, rebasing inside the VM, then retrying
  `jig merge`; a dry run reports the divergence and exits 0.

**Design principle**: the source relationship lives only in jig metadata
(`meta/<jig-name>.toml`), never in the jig copy's git config. The merge
command reads the source path from metadata and operates on the source repo
directly, leaving the jig copy unmodified.

**Visibility requirement**: The merge operates at the git level (temporary
remote, fetch, fast-forward). In a colocated jj repo, jj automatically exports
revisions to git on every operation, so agent work is normally visible to git
without extra steps. However, only commits that are reflected in git refs are
fetchable. If an agent has uncommitted working-copy changes or jj revisions
that have not been exported to git (e.g., due to a non-colocated configuration),
those changes will not be included in the merge.

**Unbookmarked-work warning**: Merge fetches the jig copy's branches
(`refs/heads/*`, which jj exports from its bookmarks); `git fetch` transfers
branches, not arbitrary commits, so committed work on no bookmark has no branch
ref to fetch and is left behind. This is the "I committed in jj but never
advanced a bookmark, so merge did nothing" trap, and it is independent of
whether the agent used a separate jj workspace. Merge resolves the requested
branch as `<remote>/<branch>` (not `<remote>/HEAD`/`FETCH_HEAD`), so it advances
exactly that branch and never fast-forwards to a different bookmark just because
the jig copy's detached git HEAD happens to sit on it; if the jig has no such
branch, merge errors rather than merging some other ref. After the merge, if jj
is available, merge runs
`mutable() ~ ::bookmarks() ~ empty() ~ working_copies()` against the jig copy
and, when it is non-empty, prints an advisory warning listing those commits and
suggesting `jj bookmark set <branch> -r <rev>`. The `~ working_copies()` term
keeps the ordinary mid-edit working copy from tripping the warning. This is
advisory only: it never fails the merge, and a failed check degrades to no
warning. Note the contrast with destroy, which *blocks* on the same unbookmarked
work rather than merely warning — merge cannot carry it, but destroy must not
lose it.

Steps:
1. Read `meta/<jig-name>.toml` to find the source path for the specified
   repo.
2. Validate: the source repo exists at that path.
3. In the source repo, add the jig copy as a temporary git remote with a
   unique name (e.g., `jig-merge-<jig-name>-<pid>`, pointing at
   `<jig-root>/data/<jig-name>/repos/writable/<repo-name>/`).
4. Fetch the repo's branches from the jig copy into the source repo.
5. Resolve the fetched head as `<remote>/<target-branch>` and classify (see the
   four outcomes above): if the source has no `<target-branch>` ref, create it at
   the fetched head; if the fetched head is an ancestor of the source branch,
   report "already up to date" and move nothing; if the source branch is a strict
   ancestor of the fetched head, fast-forward the source branch ref; otherwise
   (genuine divergence) refuse, print the hint, and exit non-zero.
6. Remove the temporary remote from the source repo.

Only the create and fast-forward outcomes change a ref; "already up to date" and
the diverged case modify nothing.

**Dry run**: With `--dry-run`, the command performs steps 1-4 (fetch into the
source repo) and then reports the same classified outcome without modifying any
refs: "already up to date", "would create `<target-branch>`" or "would
fast-forward `<target-branch>`" with the list of commits, or "Diverged — would
not merge". The temporary remote is removed.
Dry run always exits 0, since it is only a preview.

**Freshness**: The command operates on whatever state `<target-branch>` is in
at the time of merge. If the source's `<target-branch>` has advanced since the
jig was created but still contains the jig's work (e.g. another jig merged
first), the merge reports "already up to date". Only if *both* sides have
unique commits is the merge refused for divergence. The remedy is to run `jig
sync` to pull the upstream commits into the jig copy, have the agent rebase the
workspace onto the updated branch inside the VM, then retry `jig merge`, which
can then fast-forward.

**Multi-repo jigs**: Merges are per-repo. A jig with multiple writable
repos is merged one repo at a time, each with its own `jig merge` invocation.
There is no atomic cross-repo merge — the jig tool does not attempt to
coordinate changes across repositories. The user controls ordering and is
responsible for ensuring consistency. `jig status` shows each repo's
committed work beyond trunk, making partially-merged state visible. When repos have
dependencies (e.g., a library consumed by an application), merge the library
first, verify it works in the source repo, then merge the consumer.

### Syncing upstream changes

```
jig sync <jig-name> [--repo <repo-name>] [--branch <branch>] [--dry-run]
```

This pulls recent changes from the source repo into the jig copy. It is the
inverse of merge: where merge exports jig work to the source, sync imports
source updates into the jig. This keeps a long-running jig fresh when
upstream advances.

Sync is a **converge-toward-source** operation over the whole jig. Unlike
merge — which publishes local work upstream and must stay single-target — a
pull is safe to fan out, so by default sync reconciles *every* repo in the
jig, read-only repos included. Read-only copies carry no intended local
edits, so refreshing them to the source is safe. `--repo` narrows the
operation to a single repo of any mode; an unknown name errors with the list
of available repos (`RepoNotFound`). There is therefore no writable-only
ambiguity for sync to resolve (that is a merge concern).

Steps (performed for each target repo):
1. Read `meta/<jig-name>.toml` to find the source path and mode for the repo.
2. Validate: the source repo exists at that path.
3. In the jig copy, add the source repo as a temporary git remote with a
   unique name (e.g., `jig-sync-<pid>`, pointing at the source path).
4. Fetch from the source repo into the jig copy.
5. Advance the local `<branch>` (default: `main`) to match the source's
   `<branch>`, resolved as `<remote>/<branch>`. If the source has no such
   branch — e.g. an empty source whose `<branch>` is still unborn — there is
   nothing to pull: that repo touches no refs and is reported as a no-op. Sync
   deliberately does **not** fall back to `FETCH_HEAD`, which an empty fetch
   never writes (the prior cause of a cryptic `ambiguous argument 'FETCH_HEAD'`
   crash) and which could otherwise advance `<branch>` to an unrelated ref.
6. Reconcile the working copy. A writable repo is jj-colocated, so `jj git
   import` makes jj see the new commits and reconcile its working copy on the
   next operation. A read-only repo has no jj, so its checkout is forced onto
   the advanced branch (`git checkout --force`) — there are no local edits to
   lose. Writable working copies are otherwise left to jj.
7. Remove the temporary remote from the jig copy.

The result is reported as a per-repo table (each repo `updated`/`no-op`, with
its mode and old → new tips).

With `--dry-run`, sync reports the same per-repo plan (`would update` /
`no-op`) **without mutating anything**: it still fetches (which only populates
the object store and a temporary remote-tracking ref), so the reported
old → new is accurate, but skips the branch-ref update, `jj git import` and
the read-only checkout. This mirrors merge's dry-run convention.

Sync does **not** auto-rebase agent workspaces. It only makes upstream commits
available in the jig copy's revision history. The agent (or user) can then
rebase workspace revisions onto the updated branch at their discretion.

Safe to run while a VM is attached: the operation adds commits to the jig
copy's backing repo. The agent sees the new commits on its next jj operation
(e.g., `jj log`, `jj rebase`). No VM restart is needed.

### Interactive review inside the VM

For deeper review (browsing full files, navigating history), the user can
attach to the VM directly and use jj/git tools interactively within the jig.
This does not replace host-side merge as the mechanism for exporting changes.

## Listing and monitoring jigs

Progress is measured by the state of jj repos in the jig, not by agent
runtime status. The host can always inspect jig repos directly (they are
ordinary directories on the host filesystem), and the jig tool provides
commands that summarize this state across many jigs.

```
jig list [<filter>] [--verbose]
```

Shows all jigs with their attached VM (if any) and description.
VM attachment is determined by scanning symlinks in `/var/lib/jig-mounts/`
and matching targets to jig data directories.
An optional positional `<filter>` argument does substring matching across
jig names and descriptions. With `--verbose`, includes per-writable-repo
summaries: number of workspaces, number of revisions beyond the initial state,
and number of changed files. This is the primary way to scan across many jigs
and identify which ones have meaningful progress.

These metrics are derived live by shelling out to `jj` against each writable
repo's colocated copy on the host, relative to the trunk bookmark `main`:

- **workspaces**: count of lines from `jj workspace list`.
- **revisions beyond the initial state**: count of revisions in the revset
  `mutable() ~ ::present(main) ~ (empty() & description(exact:""))` — mutable
  commits that are not in the ancestry of `main` and are not *blank* (empty tree
  **and** no description). Excluding `::present(main)` drops the trunk/initial
  state; excluding only blank commits drops the fresh, undescribed per-workspace
  working-copy placeholders while still counting a described change as progress
  (matching the destroy/merge gates' shared "blank" rule). A described-but-empty
  `@` therefore counts, so the figure is not strictly independent of workspace
  count. `present(main)` makes an unborn `main` (a jig created from an empty
  source) resolve to an empty trunk rather than erroring, so such a repo reports
  0 revisions instead of degrading to "unavailable".
- **changed files**: count of file lines from `jj diff --summary -r
  'mutable() ~ ::present(main) ~ (empty() & description(exact:""))'` (the
  combined diff of that work; blank and empty commits contribute nothing
  regardless).

If a writable repo is not jj-colocated (no `.jj/` directory) or any `jj` query
fails — including when `jj` is not installed — the metrics are reported as
unavailable (JSON `null`) rather than erroring, and the command still succeeds.

`--verbose` requires running `jj log` against each writable repo in each
matching jig. These queries run in parallel to keep latency acceptable when
many jigs exist. Results are computed live (not cached), so `--verbose` is
slower than a plain `jig list` and its cost scales with the number of
matching jigs.

```
jig status <jig-name>
```

Shows detailed status for a single jig:
- Attached VM (if any)
- Paths to each writable repo on the host (so the user can run `jj` directly)
- For each writable repo: number of workspaces, revision count beyond the
  initial state, and changed files with summary stats (insertions/deletions)
- Disk usage (repos, artifacts)

The per-repo progress uses the same metric definitions as `jig list --verbose`
(workspaces, revisions beyond trunk via the revset `mutable() ~ ::present(main)
~ empty()`, changed files) and additionally reports the insertions and deletions
parsed from the summary line of `jj diff --stat -r 'mutable() ~ ::present(main)
~ empty()'`.

All progress information is derived from running `jj` (`jj workspace list`,
`jj log`, `jj diff`) against the jig copy's repos on the host. No cooperation
from the agent is required — progress is observable as long as the agent commits
to the jj repo. As with `list --verbose`, a non-colocated or unqueryable repo
reports its progress as unavailable (JSON `null`) instead of failing the
command.

## CLI command summary

| Command                  | Description                                      |
|--------------------------|--------------------------------------------------|
| `jig create <name>`   | Create a new jig                               |
| `jig fork <name> <new>` | Duplicate a jig (reflink copy)               |
| `jig destroy <name>`  | Permanently delete a jig and all its data       |
| `jig list [<filter>]` | List jigs (optional substring filter)          |
| `jig status <name>`   | Show detailed jig status and repo paths         |
| `jig attach <b> <vm>` | Attach a VM to a jig                            |
| `jig detach <b>`      | Detach VM from a jig                           |
| `jig merge <name>`    | Fast-forward source repo to the jig's commits     |
| `jig sync <name>`     | Pull upstream changes into jig repo copy        |

All commands that produce output support `--format json` for machine-readable
output. This applies to `jig list`, `jig status`, `jig merge` (result
ref), and `jig destroy` (warnings). The JSON schema mirrors the
human-readable output fields. This enables scripting, monitoring dashboards,
and composition with other tools from day one.

## Implementation notes

- **Shell completions**: Generated via `clap_complete`. `jig completions
  <shell>` outputs completion scripts for bash, zsh, and fish. Completions
  cover subcommands, flags, and dynamic values (jig names and VM names) by
  querying the meta directory and mount symlinks at completion time.
- **Language**: Rust, using `clap` for CLI argument parsing.
- **Filesystem**: Jig root may be on btrfs. Use `cp --reflink=auto` for
  repo copies to exploit copy-on-write where available.
- **jj interaction**: Shell out to `jj` CLI rather than using it as a library.
  This keeps the tool simple and avoids version coupling. jj is **optional**:
  colocated jj is the normal, recommended setup (enabling jj workspaces and the
  `--verbose`/`status` progress summaries), but git is the only hard
  requirement. The `jj` program name is resolved through a single accessor
  (`exec::jj::jj_bin`, overridable via the `JIG_JJ_BIN` environment variable —
  an internal/testing seam, also usable to point at a specific jj build). When
  the jj binary is absent the spawn fails with `NotFound`; every invocation
  site treats this the same as "repo is not colocated" — the jj step is skipped
  and the plain-git workflow proceeds. Create, sync, fast-forward merge,
  destroy, status, and list all work without jj.
- **VM management**: jig drives each VM through a configurable triple of
  *start*/*stop*/*status* commands with `{vm}` substitution (see "VMM command
  contract"). The default targets systemd units named
  `microvm@<vm-name>.service` via `systemctl`, but the commands can point at
  any VMM. virtiofsd is managed by the virtual machine manager as part of the
  VM's service dependencies; the jig tool does not invoke virtiofsd directly.
- **Symlink indirection**: Each VM's virtiofs source is a fixed path
  (`/var/lib/jig-mounts/<vm-name>`) declared in the vmm config.
  The jig tool manages this path as a symlink. This avoids rebuilding guest
  configuration on every jig swap.
- **Concurrency**: The CLI handles concurrent access with a **single global
  lock** at `<jig-root>/.lock`. Every mutating command — `create`, `fork`,
  `destroy`, `attach`, `detach`, `merge`, `sync`, and `doctor --fix` —
  acquires this one lock, exclusively, for the duration of the operation.
  Because there is only one lock there is no acquisition order and therefore
  no possibility of deadlock by construction.

  **Tradeoff**: all mutating operations serialize on this single lock, even
  across unrelated jigs. This is accepted deliberately — concurrent `jig`
  invocations are not a goal (operations are fast and there is no need to
  support many instances racing), so the simplicity of one lock outweighs the
  lost parallelism.

  Read-only commands (`list`, `status`, and plain `doctor`) do not acquire the
  lock. `doctor` takes it only with `--fix`, because that variant mutates
  on-disk state.

  The lock uses `flock(2)` with non-blocking acquisition. If it is already
  held, the command fails immediately with exit code 2 and a message
  identifying the contended lock. `flock` releases automatically on process
  exit or crash, so no stale lock cleanup is needed. The lock file is stored
  separately from metadata (`.lock` suffix) so a corrupt or missing lock file
  never prevents reading metadata.

  **Crash safety**: State-mutating operations write an intent log file
  before beginning and clear it on completion. If the process crashes
  mid-operation, the stale intent is detected on the next invocation and
  the partial state is rolled back. Intent files are per-operation
  (`.intent.<tag>.<pid>`) so concurrent operations do not clobber each
  other's recovery records. Intent recovery acquires the global lock
  before mutating state; if it is contended, recovery is deferred to
  the next clean startup. An internal `JIG_FAULT_INJECT` hook aborts the
  process at named points (e.g. `after_vm_start`, `after_data_removed`) so
  recovery can be exercised against real mid-operation crashes in tests; it
  is compiled in but inert unless the environment variable is set.

  **Signal handling**: Ctrl-C sets an atomic flag checked between major
  operation steps (cooperative cancellation). The operation returns an
  error, locks are released normally via drop, and the intent file is
  left for recovery on next startup. A second Ctrl-C aborts immediately
  with no cleanup. Exit code on interruption is 130 (128 + SIGINT).

  **Symlink validation**: Functions that read VM attachment state from
  symlinks in `mount_dir` validate that targets are absolute paths
  inside `<jig-root>/data/`. Stray or external symlinks are logged and
  ignored.

  **Filesystem safety**: Metadata writes use atomic write-to-temp-then-
  rename with fsync, so a crash never leaves a truncated TOML file.
  Symlink replacement uses the same temp-then-rename pattern.
- **Repo cache**: Bare git clones cached at `<jig-root>/.cache/repos/`,
  keyed by a hash of the source URL. Cache entries are shared across jigs
  and not automatically deleted. To reclaim space, the user can manually
  remove entries from `.cache/repos/` — these are bare clones and will be
  re-fetched on next use.
- **Error messages**: Every error must answer three questions: what happened,
  why, and what the user can do about it. Include the exact command to resolve
  the problem when one exists. Examples:

  ```
  Error: VM vm-3 is already attached to jig "auth-fix".
  To detach it first, run: jig detach auth-fix
  To use a different VM: jig attach my-feature <other-vm>
  ```

  ```
  Error: Multiple writable repos in jig "my-feature": api, frontend.
  Specify which repo to merge: jig merge my-feature --repo api
  ```

  ```
  Error: Repo name collision: both sources resolve to "utils".
  Use explicit names: --repo <source>:rw:utils-a --repo <source>:ro:utils-b
  ```

- **Disk management**: There are no size limits or quotas. `jig status`
  reports per-jig disk usage. Jigs persist until explicitly destroyed with
  `jig destroy`. The user is responsible for deciding when to destroy old
  jigs.

## Design alternative considered: three-tool split

A proposal was evaluated to split the monolithic `jig` CLI into three
independent tools along data-flow boundaries:

1. **jig** (lifecycle): create, fork, destroy, merge, sync
2. **jig-index** (content inspector): list, status — strictly read-only
3. **vm-attach** (VM binding): bind, unbind — manages symlinks and VM commands

The motivation was to separate concerns with different failure modes, different
operational cadences, and different dependencies. The tools would interact
through a shared filesystem contract (the directory layout and metadata format)
with explicit ownership rules: jig writes metadata, jig-index only reads,
vm-attach owns symlinks.

The full proposal and reviewer commentary are in `3-tools/`.

### Why it was rejected

The proposal was reviewed by all six original reviewers. Five of six recommended
against the three-binary split; one (Frazelle) supported it primarily for
privilege separation but acknowledged the coordination costs. The core issues:

**The split redistributes complexity rather than reducing it.** The total
command count goes from 10 to 11. The user must now learn three tool names
instead of one, and common workflows require context-switching between
binaries. The "merge and move on" workflow touches two binaries; checking
progress requires a different binary than creating a jig. The conceptual
overhead of the split itself is a new thing to learn.

**jig-index does not earn its existence.** Two read-only commands (list,
status) do not justify a separate binary. The four stated benefits (no lock
contention, independent evolution, different deployment profile, safety through
read-only guarantees) are all achievable through internal module discipline
without binary separation. Lock contention is a non-issue because read-only
commands already do not acquire locks. Independent evolution and daemon mode
are speculative future features. The "cannot write, cannot corrupt" property
is a code organization concern, not a process boundary concern.

**Cross-tool locking has a real race condition.** The per-jig lock (held by
jig during lifecycle operations) and the global lock (held by vm-attach
during bind/unbind) do not coordinate. A monolith can acquire both locks in
a defined order; separate binaries cannot.

**Observability fragments across three binaries.** Structured logging (already
an unresolved item from earlier reviews) becomes harder with three tools
producing three separate log streams. Reconstructing "what happened to this
jig between midnight and 6 AM" requires consulting multiple logs from
multiple tools and correlating by timestamp.

**Schema versioning becomes a compatibility matrix.** Three independently
deployable tools reading the same metadata format means jig v1.2 with
jig-index v1.1 and vm-attach v1.0 is a valid deployment. The `schema = 1`
versioning in the TOML helps but does not cover the directory layout or
symlink semantics, which are also part of the shared contract.

### What was preserved from the proposal

The architectural analysis in the three-tool proposal identified real
boundaries in the system that are worth maintaining as internal structure:

- **Ownership rules.** The ownership table (jig writes metadata, symlinks
  are the single source of truth for VM attachment, read-only operations do
  not acquire locks) is correct and should be enforced through module
  boundaries and code review within the single binary.

- **Data-flow boundaries.** The observation that lifecycle operations write
  state, inspection operations read state, and VM operations manage the
  symlink bridge is an accurate description of the information flow. These
  map to internal modules (lifecycle, index, vm) with clear responsibilities.

- **Privilege separation as a future option.** If VM management requires
  elevated privileges (VMM command access, write access to
  `/var/lib/jig-mounts/`), the vm module can be extracted into an internal
  helper binary that the main jig tool invokes — similar to how git uses
  internal binaries like `git-upload-pack` that users do not invoke directly.
  The user-facing interface remains `jig attach` and `jig detach`.

- **"What each module does NOT do" documentation.** Documenting negative
  space (what a component will not do) prevents scope creep within each
  module.

- **Visible state transitions.** The discussion confirmed that making
  state transitions visible is valuable. This principle informs error
  messages and logging throughout the tool.
