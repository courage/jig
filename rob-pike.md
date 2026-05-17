# Review of the Managed Benches Design

I have read the design document. Here is what I think.

## The core idea is sound

The fundamental insight is good: decouple persistent workspace state from
ephemeral compute. A symlink, a directory, and a TOML file. That is a
three-concept system. You could stop there and have something useful.

You did not stop there.

## Fourteen commands is thirteen too many

You have fourteen CLI subcommands. Let me list them: create, list, search,
status, attach, detach, activate, deactivate, archive, diff, log, merge,
destroy, gc. This is not a tool; it is a small empire.

Compare with `jj`, which you already depend on. Or `git`, which manages
far more complex state than this. They have many subcommands because they
manage a complicated data structure (a DAG of commits). You are managing
a directory and a TOML file.

`bench diff` and `bench log` are wrappers around `jj diff` and `jj log`.
Why do they exist? The user already has jj. The bench data directory is a
normal directory on the host filesystem. The user can `cd` into it and run
`jj log`. Wrapping jj behind your own command adds no capability and removes
flexibility. Every flag jj adds, you now have to proxy. Every option the
user wants to pass through, you have to anticipate. You will never keep up.
You will always be worse than jj.

The Unix answer: tell the user where the directory is and let them use jj
directly. If you want convenience, print the path. Let the shell do the rest.

`bench search` is `grep -l` against a directory of TOML files. This does
not need to be a subcommand. This needs to be a sentence in the README
that says "use grep."

`bench list` reads a directory of TOML files and prints a table. This is
reasonable for a tool to provide. One command.

`bench status` is `bench list` for one bench plus some jj output. If you
have `bench list`, do you also need `bench status`? Make `bench list`
accept an optional name argument. That is one command instead of two.

## Three lifecycle states is two too many

You have active, inactive, and archived. The difference between inactive
and archived is that archived also deletes the artifacts directory. Let me
say that again: you have an entire lifecycle state whose only purpose is
to delete one directory.

The difference between active and inactive is that inactive has no
ephemeral directory. So you have a second lifecycle state whose only
purpose is to delete one other directory.

If you want to delete a directory, delete a directory. `rm -rf ephemeral/`
is a command that already exists. You do not need a state machine to
express "I deleted the scratch directory." A bench either exists or it
doesn't. If you want to track whether a VM is attached, that is a boolean,
not a state.

State machines are appropriate when the states represent meaningfully
different behavior and the transitions have important preconditions. Here,
the states represent which subdirectories have been cleaned up. That is not
a state machine. That is housekeeping.

## The merge command is doing too much

`bench merge` is the most complex part of the system, and it is trying to
be three different tools: a rebase tool, a squash tool, and a merge tool.
It adds temporary remotes to the source repo, fetches, applies a strategy,
and cleans up. This is a multi-step git/jj workflow baked into a single
command with a `--strategy` flag.

Three strategies means three code paths, three sets of failure modes, three
things to test, three things for users to misunderstand. The merge command
alone is more complex than everything else in the design combined.

Here is what I would do instead: document the three-line recipe for getting
code out of a bench. Something like:

```
cd /path/to/source/repo
git remote add bench-tmp ~/benches/data/my-bench/repos/writable/my-repo
git fetch bench-tmp
```

Then the user does whatever they normally do to land code. They already
know how. They have been doing it for years. They do not need a new
command that reimplements git-rebase with a different flag name.

If you absolutely must automate this, make it a shell script. Not a Rust
subcommand with three strategies and error recovery logic.

## The directory layout is overstructured

The separation of `repos/readonly/` and `repos/writable/` is enforced by
directory path, not by permissions. The document says this explicitly. So
the enforcement is by convention and the mechanism is an extra directory
level. You could have `repos/` with a note in the metadata about which
repos are writable. But this is a minor quibble.

The real problem is the depth. To get to a file in a writable repo:

```
~/benches/data/my-bench/repos/writable/my-project/src/main.rs
```

That is seven levels deep before you reach any actual content. That path
is hostile to humans. Every `cd`, every `ls`, every tab-completion taxes
the user.

The `workspaces/` directory alongside `repos/` alongside `artifacts/`
alongside `ephemeral/` is four top-level categories of stuff inside a
bench. Do you really need all four? Workspaces are jj's concept; they
live inside the repo. Artifacts could be a directory in the repo. Ephemeral
is a tmpdir.

## The meta/data split

Separating `meta/` from `data/` is reasonable. One is mounted into the VM,
the other is not. That is a real operational distinction and it justifies
the split.

But the meta directory is a flat set of TOML files keyed by bench name
while the data directory is a tree of directories keyed by bench name.
You have duplicated the namespace. Every bench creates two things in two
places that must stay in sync. This is a source of bugs. If you delete the
data directory but not the meta file, or vice versa, you have an orphan.
The design does not discuss this failure mode.

## The symlink trick is good

The architecture for VM attachment -- a fixed symlink path that the bench
tool updates, so the NixOS configuration never changes -- is clean and
simple. It is the best part of the design. It composes properly with the
existing NixOS/systemd/virtiofs stack rather than fighting it.

More of the design should be like this.

## The repo cache

A bare clone cache keyed by URL hash, shared across benches, with a
dedicated `gc` subcommand. This is fine. It is also exactly what Nix
does with its store, what Go modules do with the module cache, and what
every other system that has had this idea does. It works.

But `bench gc` should not be a subcommand. It should be a cron job, or it
should be something the user runs with `find` and `xargs`. You are adding
a command to your tool to solve a problem that the operating system already
solves.

## Concurrency

The document says "use file locks (flock) on meta/<bench-name>.toml to
prevent races." This is fine for single-host operation but the document
does not describe what concurrent operations are actually dangerous. Two
users running `bench create` on different benches? Not a problem, no
lock needed. Two users running `bench attach` on the same bench? That
is the race. Be specific about what you are locking and why, or you
will end up with locks everywhere that slow everything down for no reason.

## What I would build instead

Here is the same system with fewer concepts:

1. A `bench create` command that sets up the directory, copies repos,
   writes a TOML file. This is the only complex operation.
2. A `bench attach` / `bench detach` pair that manages the symlink
   and restarts the VM.
3. A `bench list` command that reads the meta directory. Accept an
   optional bench name to show detail.
4. A `bench destroy` command that removes the bench.

That is five subcommands. Everything else -- diffs, logs, merging,
searching, garbage collection -- is done with existing tools (jj, git,
grep, find, rm) that are better at those jobs than anything you will
write.

No lifecycle states. A bench exists or it does not. A VM is attached or
it is not. Two booleans, not a state machine.

No merge strategies. Document the recipe for getting code out. Let the
user use git the way they already know how.

No `bench diff`, `bench log`, `bench search`. Tell the user where the
files are. Trust them to use their tools.

The goal is to manage the thing that is actually new and hard -- the
mapping between persistent directories and ephemeral VMs. Everything
else is overhead.

## Summary

The design has a sound core buried under too many features. It wants
to be a complete workstream management environment when it should be a
thin tool that does one thing: bind directories to VMs. The lifecycle
states are a state machine with no meaningful states. The merge command
reimplements git poorly. Half the subcommands are wrappers around tools
the user already has.

Less is exponentially more. Cut the fourteen commands to five. Cut the
three states to zero. Cut the three merge strategies to a paragraph in
the docs. What remains will be smaller, easier to build, easier to
understand, and more useful -- because it will compose with the rest of
the system instead of trying to replace it.

---

## Updates made to DESIGN.md

The design was substantially reduced in response to this review:

1. **14 commands reduced to 10.** `bench diff`, `bench log`, `bench search`,
   and `bench gc` were removed. The user runs jj directly against repo paths
   printed by `bench status`. `bench list` absorbed search as an optional
   positional filter argument. Two new commands were added (`bench fork` and
   `bench sync`) that provide capabilities not available through existing tools.

2. **Three lifecycle states reduced to two.** The spec now has only `active`
   and `shelved`. No `inactive`, no `archived`. Shelving clears `ephemeral/`.
   Destroying is the only way to reclaim more space. The state machine critique
   was taken directly: a bench exists or it does not, it is shelved or it is
   not.

3. **Three merge strategies reduced to one.** `bench merge` performs a rebase
   only. No `--strategy` flag. The target branch is not auto-advanced and the
   workspace is not auto-deleted. The command adds a temporary remote, fetches,
   rebases, removes the remote, and prints the resulting ref for inspection.

4. **`bench diff` and `bench log` removed.** `bench status` prints the
   host-side path to each writable repo. The user runs `jj log`, `jj diff`, or
   any other jj command directly. The spec trusts users to use their tools.

5. **`bench gc` removed.** The repo cache is user-managed (`rm -rf
   .cache/repos/` works). No subcommand for something the OS already handles.

6. **Directory depth acknowledged.** The spec now explicitly states the deep
   path is a deliberate tradeoff, explains why (self-documenting, enables
   mechanical reasoning), and notes that `bench status` prints full paths for
   copy-paste and shell completions mitigate typing cost.

**Not adopted:** The suggestion to reduce to 5 commands total was not fully
followed. `bench shelve`, `bench merge`, `bench sync`, and `bench fork` remain
because they perform multi-step operations that are error-prone when done
manually (e.g., merge involves temporary remotes, fetching, rebasing, and
cleanup). The meta/data orphan concern (deleting one without the other) is
acknowledged but not yet addressed with a repair mechanism.
