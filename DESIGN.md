# MicroVM managed benches

## Problem

Working inside an existing microVM is smooth enough, but starting work in a
VM, getting work out of a VM, and examining work in progress are all painful.
There are too many manual shell commands that have to be mediated by an agent
to be useful.

VMs are expensive resources. With only a handful available, they must be shared
across many concurrent workstreams. The bench abstraction decouples persistent
workspace state from ephemeral VM compute, so workstreams can far outnumber
VMs.

## Overview

A **bench** is a persistent directory tree on the host (naomi) that holds
everything needed for a workstream: source repositories, agent prompts,
configuration, and output artifacts. A **microVM** is ephemeral compute that
can be attached to a bench on demand via virtiofs. When the VM detaches, the
bench retains all state on disk.

## Configuration

The bench tool reads configuration from `~/.config/bench/config.toml` (or
`$XDG_CONFIG_HOME/bench/config.toml` if set). Command-line flags override
config file values. Environment variables override the config file but are
overridden by flags.

```toml
# ~/.config/bench/config.toml
root = "~/benches"                           # bench root directory
mount_dir = "/var/lib/bench-mounts"          # symlink directory for VM mounts
```

| Setting     | Flag           | Env var           | Default                    |
|-------------|----------------|-------------------|----------------------------|
| `root`      | `--root`       | `BENCH_ROOT`      | `~/benches`                |
| `mount_dir` | `--mount-dir`  | `BENCH_MOUNT_DIR` | `/var/lib/bench-mounts`    |

Resolution order (highest priority first): flag > env var > config file >
default.

The config file is optional. If absent, defaults are used. The tool never
writes to the config file.

## Directory layout

All benches live under the configured root directory (default: `~/benches`).
The root may be on a dedicated btrfs volume to enable reflink copies.

The layout separates host-only metadata from VM-visible data. Metadata is
never mounted into a VM and cannot be read or modified by sandboxed agents.

```
<bench-root>/
  meta/
    <bench-name>.toml    # one file per bench -- host-only metadata
  data/
    <bench-name>/        # this subtree is mounted into the VM
      prompt.md          # agent task prompt
      repos/
        readonly/        # repos agents must not modify
          <repo-name>/
        writable/        # repos agents work in
          <repo-name>/
      artifacts/         # output artifacts produced by agents
      workspaces/        # jj workspaces, created dynamically per agent
        <workspace-name>/
      ephemeral/         # scratch space, cleared on shelve
  .cache/
    repos/               # shared bare clone cache (by URL hash)
```

The `meta/` directory is a flat set of TOML files, one per bench. This makes
it fast to scan, filter, and search across all benches without traversing into
data directories. `bench list` reads only this directory.

The `data/<bench-name>/` subtree is what gets mounted into the VM at `/bench`.
It contains only files the agents need to access.

The host-side path to a file in a writable repo is deep (e.g.,
`~/benches/data/my-bench/repos/writable/my-project/src/main.rs`). This is a
deliberate trade-off: the structure makes the layout self-documenting and
enables the bench tool to reason about repos mechanically. `bench status`
prints full repo paths for easy copy-paste, and shell completions mitigate
the typing cost.

### meta/\<bench-name\>.toml

```toml
schema = 1                 # metadata schema version
[bench]
name = "my-feature"
description = "fix auth token refresh bug in session middleware"
state = "active"           # "active" | "shelved"
created = "2026-05-16T..."
last_active = "2026-05-16T..."   # last time state became active
last_merged = "2026-05-17T..."   # last successful bench merge (optional)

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
The current schema version is `1`. When the tool reads a TOML file with a
schema version higher than it supports, it errors rather than silently
misinterpreting fields. When adding new fields in future versions, the tool
treats missing fields as having their default values, so older metadata files
remain readable without migration.

All fields are required except `description`, `last_active`, and
`last_merged` (all optional). `description` is a short one-line
human-readable summary of the bench's purpose, used by `bench list`.
`last_active` is updated whenever the bench transitions to active state
(including on creation). `last_merged` is updated on each successful `bench
merge`. These timestamps enable queries like "benches inactive for more than
a week" for cleanup decisions.

`source` may be either a local absolute path or a URL. When a URL is
provided, the tool clones the repo on bench creation and caches the bare
clone under `<bench-root>/.cache/repos/` keyed by a hash of the URL for
reuse across benches.

VM attachment is **not** recorded in metadata. The symlinks at
`/var/lib/bench-mounts/` are the single source of truth for which VM is
attached to which bench. See "VM attachment" below.

### prompt.md

Lives inside the data directory at `data/<bench-name>/prompt.md` so agents in
the VM can read it. Follow-up prompts generated by agents during execution are
stored alongside it as `prompt-followup-<n>.md`.

## Bench lifecycle

A bench is always in exactly one of two states:

| State    | What is preserved                                        | What is deleted |
|----------|----------------------------------------------------------|-----------------|
| active   | repos, workspaces, artifacts, ephemeral, meta, prompt  | nothing         |
| shelved  | repos, workspaces, artifacts, meta, prompt              | ephemeral/      |

Transitions are manual only, via CLI commands:

```
active  --[bench shelve]---> shelved
shelved --[bench attach]---> active  (implicit activation)
```

A VM may only be attached to an **active** bench. Attaching a VM to a
shelved bench implicitly activates it first. Shelving or destroying a bench
that has a VM attached is an error -- detach the VM first. (Attachment is
determined by checking symlinks, not metadata.)

## VM attachment

A bench is exposed to a VM as a virtiofs share. The host sees all filesystem
changes in real time, which enables host-side monitoring of agent progress.

### Architecture

VMs are managed by the NixOS microvm module. Their NixOS configuration is
immutable -- it is not regenerated when benches are swapped. Instead, each VM's
virtiofs source is declared as a fixed path:

```
/var/lib/bench-mounts/<vm-name>     # symlink managed by bench tool
```

The bench tool manages this symlink to point at the active bench's data
directory (`<bench-root>/data/<bench-name>/`). Swapping benches means updating
the symlink and restarting the VM. virtiofsd resolves the symlink at startup,
so the Nix configuration never changes.

The NixOS guest configuration mounts the virtiofs share at `/bench` on boot.
The guest does not need to know which bench is attached.

### Constraints

- A bench may have at most one VM attached at a time.
- A VM may serve exactly one bench at a time.
- Attaching a VM to a bench that is already attached to a different VM is an
  error. Detach first.

### What the VM sees

```
/bench/
  prompt.md
  repos/
    readonly/
    writable/
  artifacts/
  workspaces/
  ephemeral/
```

No host metadata is visible inside the VM. The entire share is mounted
read-write. Read-only vs. writable repos are distinguished by directory
structure (`repos/readonly/` vs. `repos/writable/`), not by mount-level
permissions. Since repos in the bench are copies, not originals, accidental
writes to a read-only repo are recoverable by re-creating the bench.

## Agent workspaces

Multiple agents may run concurrently within a single VM, each operating in its
own jj workspace. Workspaces are created dynamically on demand.

Each writable repo has a single jj repository (the backing repo). Agents work
in jj workspaces that are created under `workspaces/<workspace-name>/` and
point at the relevant backing repo. This gives each agent an isolated working
copy while sharing revision history.

Workspace naming convention: `<repo-name>-<agent-id>` (e.g.,
`my-project-agent-1`).

From the host, the backing repo is always visible and can be queried with `jj`
to see all workspace state, revision history, and diffs without entering the
VM.

## Agent contract

The bench tool's responsibility ends at placing files in the correct layout.
Launching agents, setting up terminal sessions, and orchestrating work are
handled by separate bootstrap tooling (outside the scope of this spec). The
contract below defines what agents can rely on and what they are responsible
for.

### Paths available to the agent

| Path                        | Contents                                    |
|-----------------------------|---------------------------------------------|
| `/bench/prompt.md`          | The task description (read-only by convention) |
| `/bench/repos/writable/`   | Repos the agent may modify                  |
| `/bench/repos/readonly/`   | Reference repos (read-only by convention)   |
| `/bench/artifacts/`         | Output artifacts the agent produces         |
| `/bench/workspaces/`        | jj workspaces (one per agent per repo)      |
| `/bench/ephemeral/`         | Scratch space, cleared on shelve            |

These paths are stable across all benches. An agent does not need to know
which bench it is in or which VM it is running on.

`prompt.md` is a copy placed by `bench create`; the original remains wherever
the user authored it. The mount is read-write so the file is technically
modifiable by the agent, but this is harmless — it is a copy, and re-creating
the bench restores it. Agents should treat it as read-only.

### Agent responsibilities

- **Read the prompt** at `/bench/prompt.md` to discover its task.
- **Discover repos** by listing `/bench/repos/writable/` (repos to modify)
  and `/bench/repos/readonly/` (reference material). The prompt should
  indicate which repos are relevant to the task, but the directory listing
  is the definitive source.
- **Create its own jj workspace** for each writable repo it intends to
  modify, using `jj workspace add` under
  `/bench/workspaces/<workspace-name>/`. Workspace naming convention:
  `<repo-name>-<agent-id>`. An agent working across multiple repos creates
  one workspace per repo.
- **Commit work to the jj repo.** Progress is only visible to the host if
  it is committed. The host measures progress by inspecting jj revisions;
  uncommitted working-copy changes are not observable from outside the VM.
- **Write output artifacts** to `/bench/artifacts/` if the task produces
  deliverables beyond code changes.

### What agents must not assume

- No network access (VMs may be air-gapped).
- No git remotes in the repo (they are stripped at bench creation).
- No knowledge of the host filesystem layout.
- No other agent is or isn't running concurrently (the workspace provides
  isolation regardless).

### Out of scope

The bench tool does not track whether an agent is running, finished, or
failed. It has no concept of task completion. Detecting agent status,
signaling completion, and orchestrating retries are the responsibility of a
higher-level orchestration layer (outside the scope of this spec). The bench
tool measures *progress* (via jj revision history) but not *outcome*.

## Creating a bench

```
bench create <name> \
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

Steps performed by `bench create`:
1. Create the data directory tree at `<bench-root>/data/<name>/`.
2. For each repo:
   - If local path: create a reflink copy (`cp --reflink=auto`) into
     `data/<name>/repos/writable/<repo-name>/` or
     `data/<name>/repos/readonly/<repo-name>/` based on the `:rw`/`:ro` flag.
   - If remote URL: check the repo cache. If not cached, `git clone --bare`
     into the cache. Then create a local clone from the cache into the
     appropriate `repos/writable/` or `repos/readonly/` subdirectory.
3. For writable repos, initialize a jj repo (`jj git init --colocate`) if not
   already present.
4. Remove any git remotes from the bench copy. The bench copy must not contain
   references to host paths or upstream URLs — the source relationship is
   recorded only in bench metadata (`meta/<name>.toml`), never in the repo's
   git config. This prevents leaking host filesystem information into the VM
   and avoids dangling remote references that don't resolve inside the guest.
5. Copy the prompt file into the bench as `data/<name>/prompt.md`.
6. Write `meta/<name>.toml` with state set to `active`.

Creation is atomic: if any step fails, the partially-created data directory is
deleted and the error is reported. The repo cache is not affected by rollback
(it is shared infrastructure, not part of the bench). The user retries with
the same command; cached repos make subsequent attempts fast.

## Forking a bench

```
bench fork <existing-name> <new-name> [--description "..."]
```

Creates an independent copy of an existing bench. This is useful for trying
multiple approaches from the same starting point without re-running expensive
setup or losing agent progress.

Steps:
1. Validate: `<existing-name>` exists.
2. Create `data/<new-name>/` as a reflink copy of `data/<existing-name>/`
   (`cp --reflink=auto -a`). This is near-instant on btrfs and preserves all
   repo state, workspaces, artifacts, and prompts.
3. Copy `meta/<existing-name>.toml` to `meta/<new-name>.toml`. Update the
   `name` field to `<new-name>`, set `description` if `--description` was
   provided (otherwise inherit from source), and set `state = "active"`.
4. Source repo references in metadata are preserved — the fork tracks the same
   upstream repos as the original.

Forking is a host-side filesystem operation on the data directory. It is safe
regardless of whether the source bench has a VM attached — the VM's virtiofs
share is unaffected because the fork creates a new directory, not modifying the
original.

If `<new-name>` already exists, the command fails with an error. Forking is
atomic: if the copy fails partway through, the partially-created data directory
and metadata file are cleaned up.

## Destroying a bench

```
bench destroy <bench-name> [--force]
```

Permanently deletes a bench's data directory and metadata file. This is
irreversible.

Steps:
1. Validate: no VM is attached to this bench (check symlinks). If one is,
   error — detach first.
2. Check for unmerged workspaces (workspaces containing revisions that have
   not been merged back to their source repos). If any exist, print a warning
   listing them and abort unless `--force` is provided.
3. Delete `<bench-root>/data/<bench-name>/`.
4. Delete `<bench-root>/meta/<bench-name>.toml`.

With `--force`, step 2 warnings are printed but do not prevent deletion.
Without `--force`, the user must explicitly acknowledge data loss when
unmerged work exists.

## Attaching a VM

```
bench attach <bench-name> <vm-name>
```

Steps:
1. Acquire the global attach/detach lock (see "Concurrency" below).
2. Validate: the bench exists. If shelved, activate it.
3. Validate: the VM is not currently attached to a bench (check whether a
   symlink exists at `/var/lib/bench-mounts/<vm-name>` and points to a valid
   bench data directory). If it is attached, error with a message naming the
   current bench.
4. Validate: no other VM is already attached to this bench (scan all symlinks
   in `/var/lib/bench-mounts/` to check none point at this bench's data
   directory). If one is, error.
5. Stop the VM's systemd unit (`microvm@<vm-name>.service`).
6. Create the symlink at `/var/lib/bench-mounts/<vm-name>` pointing to
   `<bench-root>/data/<bench-name>/`. Use atomic symlink replacement
   (`symlink()` to a temp path + `rename()` over the target) to avoid a
   window where the path is absent.
7. Start the VM's systemd unit. virtiofsd resolves the symlink and serves
   the bench's data directory. The guest auto-mounts it at `/bench` on boot.
8. Release the lock.

If step 7 fails (VM fails to start), the symlink is removed and the error is
reported. The bench remains active with no VM attached.

```
bench detach <bench-name>
```

Steps:
1. Acquire the global attach/detach lock.
2. Find the VM attached to this bench by scanning symlinks in
   `/var/lib/bench-mounts/` for one that points at this bench's data
   directory. If none found, error.
3. Stop the VM's systemd unit (`microvm@<vm-name>.service`).
4. Remove the symlink at `/var/lib/bench-mounts/<vm-name>`.
5. Release the lock. Bench remains in its current lifecycle state.

`bench detach` also accepts `--vm <vm-name>` to detach by VM name instead of
bench name. This is useful when the user's intent is "free up this VM" rather
than "disconnect this bench."

### Stale attachments

If a VM crashes or is stopped externally, the symlink remains but the VM is
not running. `bench detach` handles this gracefully: it removes the symlink
regardless of whether the VM is actually running. `bench status` detects
staleness by checking whether the symlinked VM's systemd unit is active.

## Reviewing and merging code

### Host-side inspection

`bench status` prints the path to each writable repo in the bench. The user
runs `jj diff`, `jj log`, or any other jj command directly against those
paths on the host filesystem. Any jj-compatible diff tool can be used (e.g.,
`jj diff --tool difftastic`, `jj diff --tool meld`). No wrapper commands are
needed — the repos are ordinary directories accessible from the host at all
times.

### Merging changes back to source

```
bench merge <bench-name> [--repo <repo-name>] [--workspace <workspace-name>] \
  [--branch <target-branch>] [--dry-run]
```

This exports changes from a bench workspace back to the source repository on
the host. It is the single mechanism for getting agent work out of a bench and
into the upstream repo. The command operates entirely on the host.

`--repo` and `--workspace` are optional when unambiguous. If the bench has
exactly one writable repo, it is used automatically. If that repo has exactly
one workspace, it is used automatically. When multiple repos or workspaces
exist, the flags are required and the command errors with a list of available
options if they are omitted.

Merge always rebases: the workspace's revisions are rebased onto the tip of
`<target-branch>` (default: `main`) in the source repo. The result is left as
a ref for user inspection — the target branch is **not** auto-advanced and the
workspace is **not** auto-deleted. This gives the user a chance to review the
rebased result before advancing the branch themselves.

**Design principle**: the source relationship lives only in bench metadata
(`meta/<bench-name>.toml`), never in the bench copy's git config. The merge
command reads the source path from metadata and operates on the source repo
directly, leaving the bench copy unmodified.

**Visibility requirement**: The merge operates at the git level (temporary
remote, fetch, rebase). In a colocated jj repo, jj automatically exports
revisions to git on every operation, so agent work is normally visible to git
without extra steps. However, only commits that are reflected in git refs are
fetchable. If an agent has uncommitted working-copy changes or jj revisions
that have not been exported to git (e.g., due to a non-colocated configuration),
those changes will not be included in the merge.

Steps:
1. Read `meta/<bench-name>.toml` to find the source path for the specified
   repo.
2. Validate: the source repo exists at that path.
3. In the source repo, add the bench copy as a temporary git remote with a
   unique name (e.g., `bench-merge-<bench-name>-<pid>`, pointing at
   `<bench-root>/data/<bench-name>/repos/writable/<repo-name>/`).
4. Fetch the workspace's revisions from the bench copy into the source repo.
5. Rebase the fetched revisions onto the tip of `<target-branch>`.
6. Remove the temporary remote from the source repo.
7. Print the resulting ref so the user can inspect before advancing the branch.

If step 5 fails (e.g., conflicts during rebase), the command aborts, removes
the temporary remote, and reports the conflict. The bench workspace is not
deleted, allowing the user to resolve the issue (either manually in the source
repo or by sending the agent back to fix conflicts).

**Dry run**: With `--dry-run`, the command performs steps 1-4 (fetch into the
source repo) and prints which revisions would be rebased onto which branch,
without actually performing the rebase. The temporary remote is removed and
no refs are modified. This lets the user preview the merge before committing
to it.

**Freshness**: The command operates on whatever state `<target-branch>` is in
at the time of merge. If the source repo's main has advanced since the bench
was created, the rebase will incorporate those changes. If the workspace
changes conflict with newer upstream work, the rebase fails and the user must
resolve this — either by running `bench sync` to pull upstream changes into
the bench copy and having the agent rebase, or by resolving manually in the
source repo.

**Multi-repo benches**: Merges are per-repo. A bench with multiple writable
repos is merged one repo at a time, each with its own `bench merge` invocation.
There is no atomic cross-repo merge — the bench tool does not attempt to
coordinate changes across repositories. The user controls ordering and is
responsible for ensuring consistency. `bench status` shows which workspaces
remain unmerged, making partially-merged state visible. When repos have
dependencies (e.g., a library consumed by an application), merge the library
first, verify it works in the source repo, then merge the consumer.

### Syncing upstream changes

```
bench sync <bench-name> [--repo <repo-name>] [--branch <branch>]
```

This pulls recent changes from the source repo into the bench copy. It is the
inverse of merge: where merge exports bench work to the source, sync imports
source updates into the bench. This keeps a long-running bench fresh when
upstream advances.

`--repo` is optional when the bench has exactly one writable repo. When
multiple writable repos exist, the flag is required and the command errors
with a list of available repos if omitted.

Steps:
1. Read `meta/<bench-name>.toml` to find the source path for the specified
   repo.
2. Validate: the source repo exists at that path. The repo must be writable
   in the bench (syncing a read-only repo is an error — recreate the bench
   instead).
3. In the bench copy, add the source repo as a temporary git remote with a
   unique name (e.g., `bench-sync-<pid>`, pointing at the source path).
4. Fetch from the source repo into the bench copy.
5. Update the tracked branch bookmark in the bench copy to match the source's
   `<branch>` (default: `main`).
6. Remove the temporary remote from the bench copy.

Sync does **not** auto-rebase agent workspaces. It only makes upstream commits
available in the bench copy's revision history. The agent (or user) can then
rebase workspace revisions onto the updated branch at their discretion.

Safe to run while a VM is attached: the operation adds commits to the bench
copy's backing repo. The agent sees the new commits on its next jj operation
(e.g., `jj log`, `jj rebase`). No VM restart is needed.

Like merge, sync is per-repo. A bench with multiple writable repos is synced
one repo at a time.

### Interactive review inside the VM

For deeper review (browsing full files, navigating history), the user can
attach to the VM directly and use jj/git tools interactively within the bench.
This does not replace host-side merge as the mechanism for exporting changes.

## Listing and monitoring benches

Progress is measured by the state of jj repos in the bench, not by agent
runtime status. The host can always inspect bench repos directly (they are
ordinary directories on the host filesystem), and the bench tool provides
commands that summarize this state across many benches.

```
bench list [<filter>] [--state <state>] [--verbose]
```

Shows all benches with their state, attached VM (if any), and description.
VM attachment is determined by scanning symlinks in `/var/lib/bench-mounts/`
and matching targets to bench data directories.
An optional positional `<filter>` argument does substring matching across
bench names and descriptions. With `--verbose`, includes per-repo summaries:
number of workspaces, number of revisions beyond the initial state, and number
of changed files. This is the primary way to scan across many benches and
identify which ones have meaningful progress.

`--verbose` requires running `jj log` against each writable repo in each
matching bench. These queries run in parallel to keep latency acceptable when
many benches exist. Results are computed live (not cached), so `--verbose` is
slower than a plain `bench list` and its cost scales with the number of
matching benches.

```
bench status <bench-name>
```

Shows detailed status for a single bench:
- Lifecycle state
- Attached VM (if any)
- Paths to each writable repo on the host (so the user can run `jj` directly)
- For each writable repo: list of workspaces with changes, revision count
  beyond initial state, changed files with summary stats (insertions/deletions)
- Disk usage (repos, artifacts, ephemeral)

All progress information is derived from running `jj log` and `jj diff`
against the bench copy's repos on the host. No cooperation from the agent is
required — progress is observable as long as the agent commits to the jj repo.

## CLI command summary

| Command                  | Description                                      |
|--------------------------|--------------------------------------------------|
| `bench create <name>`   | Create a new bench                               |
| `bench fork <name> <new>` | Duplicate a bench (reflink copy)               |
| `bench destroy <name>`  | Permanently delete a bench and all its data       |
| `bench list [<filter>]` | List benches (optional substring filter)          |
| `bench status <name>`   | Show detailed bench status and repo paths         |
| `bench attach <b> <vm>` | Attach a VM to a bench (activates if shelved)     |
| `bench detach <b>`      | Detach VM from a bench                           |
| `bench shelve <name>`   | Shelve a bench (clears ephemeral/)                |
| `bench merge <name>`    | Rebase workspace changes into source repo         |
| `bench sync <name>`     | Pull upstream changes into bench repo copy        |

All commands that produce output support `--format json` for machine-readable
output. This applies to `bench list`, `bench status`, `bench merge` (result
ref), and `bench destroy` (warnings). The JSON schema mirrors the
human-readable output fields. This enables scripting, monitoring dashboards,
and composition with other tools from day one.

## Implementation notes

- **Shell completions**: Generated via `clap_complete`. `bench completions
  <shell>` outputs completion scripts for bash, zsh, and fish. Completions
  cover subcommands, flags, and dynamic values (bench names, VM names, repo
  names) by querying the meta directory and mount symlinks at completion time.
- **Language**: Rust, using `clap` for CLI argument parsing.
- **Filesystem**: Bench root may be on btrfs. Use `cp --reflink=auto` for
  repo copies to exploit copy-on-write where available.
- **jj interaction**: Shell out to `jj` CLI rather than using it as a library.
  This keeps the tool simple and avoids version coupling.
- **VM management**: VMs are NixOS microvm systemd units
  (`microvm@<vm-name>.service`). The bench tool starts/stops these units via
  `systemctl`. virtiofsd is managed by the microvm module as part of the VM's
  service dependencies. The bench tool does not invoke virtiofsd directly.
- **Symlink indirection**: Each VM's virtiofs source is a fixed path
  (`/var/lib/bench-mounts/<vm-name>`) declared in the immutable NixOS config.
  The bench tool manages this path as a symlink. This avoids rebuilding NixOS
  configuration on every bench swap.
- **Concurrency**: The CLI must handle concurrent access safely. Use
  `flock` on `meta/<bench-name>.toml` to prevent races on single-bench
  state transitions (e.g., two concurrent `bench shelve` calls on the same
  bench). Use a separate global lock file (`<bench-root>/.lock`) for
  attach/detach operations, which must enforce cross-bench invariants (a VM
  may serve only one bench at a time). The global lock is held only for the
  duration of the attach/detach sequence. `flock` releases automatically on
  process death, so no stale lock cleanup is needed.
- **Repo cache**: Bare git clones cached at `<bench-root>/.cache/repos/`,
  keyed by a hash of the source URL. Cache entries are shared across benches
  and not automatically deleted. To reclaim space, the user can manually
  remove entries from `.cache/repos/` — these are bare clones and will be
  re-fetched on next use.
- **Error messages**: Every error must answer three questions: what happened,
  why, and what the user can do about it. Include the exact command to resolve
  the problem when one exists. Examples:

  ```
  Error: VM vm-3 is already attached to bench "auth-fix".
  To detach it first, run: bench detach auth-fix
  To use a different VM: bench attach my-feature <other-vm>
  ```

  ```
  Error: Multiple writable repos in bench "my-feature": api, frontend.
  Specify which repo to merge: bench merge my-feature --repo api
  ```

  ```
  Error: Repo name collision: both sources resolve to "utils".
  Use explicit names: --repo <source>:rw:utils-a --repo <source>:ro:utils-b
  ```

- **Disk management**: There are no size limits or quotas. `bench status`
  reports per-bench disk usage. Shelved benches persist until explicitly
  destroyed with `bench destroy`. The user is responsible for deciding when
  to destroy old benches.

## Design alternative considered: three-tool split

A proposal was evaluated to split the monolithic `bench` CLI into three
independent tools along data-flow boundaries:

1. **bench** (lifecycle): create, fork, destroy, shelve, activate, merge, sync
2. **bench-index** (content inspector): list, status — strictly read-only
3. **vm-attach** (VM binding): bind, unbind — manages symlinks and systemd

The motivation was to separate concerns with different failure modes, different
operational cadences, and different dependencies. The tools would interact
through a shared filesystem contract (the directory layout and metadata format)
with explicit ownership rules: bench writes metadata, bench-index only reads,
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
progress requires a different binary than creating a bench. The conceptual
overhead of the split itself is a new thing to learn.

**bench-index does not earn its existence.** Two read-only commands (list,
status) do not justify a separate binary. The four stated benefits (no lock
contention, independent evolution, different deployment profile, safety through
read-only guarantees) are all achievable through internal module discipline
without binary separation. Lock contention is a non-issue because read-only
commands already do not acquire locks. Independent evolution and daemon mode
are speculative future features. The "cannot write, cannot corrupt" property
is a code organization concern, not a process boundary concern.

**The split creates a new command to solve a problem it introduced.** In the
monolith, `bench attach` implicitly activates a shelved bench — one command,
one intent. With the split, vm-attach cannot write metadata, so the user must
run `bench activate` then `vm-attach bind` — two commands across two binaries
for the same intent. The alternative (vm-attach shells out to bench) would
reintroduce the coupling the split was supposed to eliminate.

**Cross-tool locking has a real race condition.** The per-bench lock (held by
bench during lifecycle operations) and the global lock (held by vm-attach
during bind/unbind) do not coordinate. This allows `bench shelve` and
`vm-attach bind` to interleave: vm-attach reads metadata showing
`state = "active"` before bench writes `state = "shelved"`, resulting in a
VM attached to a shelved bench — a state the design says should not exist.
The "lock scopes never overlap, making deadlocks impossible" property is
precisely the problem: deadlocks are impossible but so is mutual exclusion
across the two scopes. A monolith can acquire both locks in a defined order.

**Observability fragments across three binaries.** Structured logging (already
an unresolved item from earlier reviews) becomes harder with three tools
producing three separate log streams. Reconstructing "what happened to this
bench between midnight and 6 AM" requires consulting multiple logs from
multiple tools and correlating by timestamp.

**Schema versioning becomes a compatibility matrix.** Three independently
deployable tools reading the same metadata format means bench v1.2 with
bench-index v1.1 and vm-attach v1.0 is a valid deployment. The `schema = 1`
versioning in the TOML helps but does not cover the directory layout or
symlink semantics, which are also part of the shared contract.

### What was preserved from the proposal

The architectural analysis in the three-tool proposal identified real
boundaries in the system that are worth maintaining as internal structure:

- **Ownership rules.** The ownership table (bench writes metadata, symlinks
  are the single source of truth for VM attachment, read-only operations do
  not acquire locks) is correct and should be enforced through module
  boundaries and code review within the single binary.

- **Data-flow boundaries.** The observation that lifecycle operations write
  state, inspection operations read state, and VM operations manage the
  symlink bridge is an accurate description of the information flow. These
  map to internal modules (lifecycle, index, vm) with clear responsibilities.

- **Privilege separation as a future option.** If VM management requires
  elevated privileges (systemctl access, write access to
  `/var/lib/bench-mounts/`), the vm module can be extracted into an internal
  helper binary that the main bench tool invokes — similar to how git uses
  internal binaries like `git-upload-pack` that users do not invoke directly.
  The user-facing interface remains `bench attach` and `bench detach`.

- **"What each module does NOT do" documentation.** Documenting negative
  space (what a component will not do) prevents scope creep within each
  module.

- **Explicit activation over implicit.** While not splitting the binary,
  the discussion confirmed that making state transitions visible is valuable.
  The current design preserves implicit activation on attach (one command for
  "give me a VM on this bench") because it is the better UX within a single
  tool, but the principle of visible state transitions informs error messages
  and logging.
