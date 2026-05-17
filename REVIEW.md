# DESIGN.md review issues

Open issues from a design review of DESIGN.md. Issues that have already been
resolved in the current document are not listed.

## 1. Repo name derivation is ambiguous

The CLI syntax `--repo /path/to/repo:rw` does not include an explicit name.
For `/home/mike/repos/my-project`, the name is presumably `my-project`. For
`https://github.com/org/docs.git`, is it `docs`? `org-docs`? The `name` field
exists in the TOML but the CLI `create` syntax has no way to set it.

Name collisions are also unhandled. Two repos with the same leaf name (e.g.,
`github.com/org-a/utils.git` and `github.com/org-b/utils.git`) would both
resolve to `utils`.

The spec should either add a `--repo <source>:<mode>:<name>` syntax or define
unambiguous name derivation rules with collision detection.

## 2. jj workspace mechanics need more precision

The `workspaces/` directory is a sibling of `repos/`. Each workspace needs to
reference a backing repo at `../repos/writable/<repo-name>/.jj/repo/store`.
The spec should state which jj commands create and manage these workspaces
(presumably `jj workspace add`), and how the path relationship between
workspace and backing repo is established.

The merge workflow says it "squashes the workspace revisions into the backing
repo's main branch." This isn't a jj operation -- in jj, workspace revisions
are already in the same repo. The spec needs to describe the actual jj
commands that constitute a merge. Possible operations: `jj squash`, `jj
rebase`, or creating a new revision. The choice affects how history looks
after merge.

## 3. `bench init` is underspecified

The spec mentions `bench init <name>` as an alternative to `bench create`, for
cases where you write the config and prompt by hand. But:

- It still references "config.toml" in the prose; this is now
  `meta/<name>.toml`.
- There's no description of what `init` validates.
- What happens if the data directory has repos that don't match the metadata?
- What happens if the metadata file already exists?

Either specify `bench init` fully or remove it. If it's meant to be an
escape hatch for advanced use, say so and define minimum validation.

## 4. Multi-repo agent coordination is unaddressed

A bench can have multiple writable repos. The workspace naming convention
(`<repo-name>-<agent-id>`) implies one workspace per repo per agent. But the
prompt is per-bench, not per-repo.

If an agent's task spans a library and its consumer (two writable repos), it
needs two workspaces and must coordinate changes across them. The spec doesn't
say how this works. Is the agent responsible for managing its own set of
workspaces? Does `bench merge` handle cross-repo changes atomically?

## 5. No recovery from partial `bench create` failures

`bench create` performs 5 steps. If step 2 fails after cloning some repos
(e.g., a remote URL is unreachable), the data directory exists in a half-built
state and no metadata file has been written (step 5 hasn't run yet).

The spec should define:
- Whether creation is atomic (all-or-nothing with rollback on failure).
- Or whether partial state is acceptable, and if so, how it's detected and
  cleaned up (e.g., `bench init` can complete a partial creation).

## 6. `bench destroy` with a VM attached is unspecified

What happens if you run `bench destroy <name>` and the bench has a VM
attached? Options: error (require detach first), force-detach then destroy, or
require a `--force` flag. The spec should pick one.

## 7. No concept of "done"

The lifecycle states (active/inactive/archived) describe storage policy, not
workflow state. There is no way for an agent to signal that its task is
complete, and no way for the host to distinguish between "agent is still
working," "agent finished successfully," and "agent is stalled/failed."

`bench watch` polls the filesystem, which is a heuristic. Consider whether the
spec needs:
- A completion signal from agent to host (e.g., a sentinel file in the bench
  data directory).
- A `status` or `outcome` field in metadata (e.g., "running", "completed",
  "failed").
- Or whether this is explicitly out of scope, with the expectation that a
  higher-level orchestration layer handles it.

## 8. prompt.md is writable by the VM

The prompt lives in the data directory, which is mounted read-write. An agent
can modify or delete the original prompt. The follow-up prompt pattern
(`prompt-followup-<n>.md`) suggests agents should write to the bench, but the
primary prompt -- the human's original task description -- should probably not
be modifiable by the agent.

Options:
- Accept this as a non-issue (it's a copy, the original is elsewhere).
- Make `prompt.md` read-only via file permissions (best-effort, VM root can
  override).
- Move the original prompt to `meta/` and have `bench create` place a copy in
  data. The copy is the "working" prompt the agent can annotate.

## 9. Disk space has no management story

With hundreds of benches, each containing reflink-copied repos and artifacts,
disk usage could grow significantly. The repo cache is "never automatically
deleted." Archived benches retain repos and workspaces indefinitely.

The spec should address:
- Whether `bench list` or `bench status` should warn about aggregate disk
  usage.
- Whether there's a `bench gc` or similar command for cache cleanup.
- Whether there are any size limits or quotas.
- Or whether this is explicitly deferred and the user is expected to manage
  disk usage manually (in which case, say so).

## 10. No description of the in-VM agent experience

The spec describes the host-side tooling thoroughly but says nothing about what
happens inside the VM. Questions an implementer will face:

- How does an agent discover the prompt? Convention (`/bench/prompt.md`) is
  implied but never stated as a contract.
- How does an agent know which workspace to use? Who creates it -- the agent,
  or the bench tool?
- Is there a bootstrap script or entrypoint that runs on VM boot?
- How does the agent know which repos it should work on?

Without this, every agent implementation will invent its own bootstrap
convention, making the bench abstraction leaky. Even if the in-VM experience
is out of scope for this tool, the spec should define the contract: what
files/paths agents can rely on and what conventions they must follow.

---

## Updates made to DESIGN.md

All ten issues above have been addressed:

1. **Repo name derivation** -- Resolved. The `--repo` flag now supports
   `<source>:<mode>:<name>` syntax. Parsing splits from the right. Name is
   derived from the last path component (stripping `.git`). Collisions are
   detected at creation time with an error suggesting the explicit name syntax.

2. **jj workspace mechanics** -- Resolved. The spec states agents use
   `jj workspace add` under `/bench/workspaces/<workspace-name>/`. The merge
   workflow was rewritten to operate at the git level (temporary remote, fetch,
   rebase onto target branch) rather than using jj squash.

3. **`bench init` underspecified** -- Resolved by removal. The command no
   longer exists. `bench create` is the only way to create a bench.

4. **Multi-repo agent coordination** -- Resolved. The spec explicitly states
   merges are per-repo, agents manage their own workspaces, and there is no
   atomic cross-repo merge. The "Agent responsibilities" section defines the
   contract.

5. **No recovery from partial `bench create` failures** -- Resolved. Creation
   is explicitly atomic: if any step fails, the partially-created data
   directory is deleted. The repo cache is unaffected by rollback.

6. **`bench destroy` with a VM attached** -- Resolved. It is an error; the
   user must detach first.

7. **No concept of "done"** -- Resolved. Explicitly declared out of scope.
   The bench tool measures progress (via jj revision history) but not outcome.
   Agent status tracking is the responsibility of a higher-level orchestration
   layer.

8. **prompt.md is writable by the VM** -- Resolved. The spec acknowledges it
   is a copy, states the agent should treat it as read-only, and notes that
   modification is harmless since the original remains elsewhere.

9. **Disk space management** -- Resolved. Explicitly deferred: no limits or
   quotas, `bench status` reports disk usage, user manages cleanup via `bench
   destroy`. The `bench gc` command was removed entirely.

10. **No description of in-VM agent experience** -- Resolved. The "Agent
    contract" section defines stable paths, agent responsibilities, what agents
    must not assume, and what is out of scope for the bench tool.
