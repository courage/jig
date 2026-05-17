# Design Review: `bench` CLI

I have been asked to review this design document as if I were antirez. I will
try to honor that request honestly. The design is competent -- there are real
ideas here -- but it has the disease that many systems get when smart people
design them in a document before writing code: it has more concepts than it
needs.

Let me go through my concerns.

## Fourteen commands is too many

The CLI summary table lists 14 commands. For a tool that manages directories
and symlinks -- which is fundamentally what this is -- that is a lot. Let me
look at what each one does:

- `create`, `destroy` -- yes, these must exist.
- `list`, `status` -- yes.
- `attach`, `detach` -- yes, this is the core operation.
- `activate`, `deactivate`, `archive` -- three commands for lifecycle. I will
  come back to this.
- `diff`, `log` -- thin wrappers around `jj`.
- `merge` -- real functionality.
- `search` -- substring search over names and descriptions.
- `gc` -- cache pruning.

That is 14 commands the user must learn. Redis had five string commands at
launch. I think you can get this down to about 8-9 without losing anything.

### `search` should be a flag on `list`

`bench list --filter <query>` or even just `bench list <query>`. Having a
separate `search` command implies a different kind of operation, but the
document says it is just substring matching over the meta directory -- exactly
what `list` already reads. Every additional top-level command is a concept the
user must hold in their head. This one does not earn its place.

### `diff` and `log` are not pulling their weight

The document itself says these are equivalent to running `jj diff` and `jj log`
against the backing repo. So they are convenience aliases. The problem is that
they are *leaky* convenience aliases -- the user will inevitably want to pass
jj flags through (`--tool difftastic`, `--revisions`, etc.), and you will end
up either reimplementing jj's argument parser or adding a `--` passthrough.
Either way you lose.

Instead, `bench status` could print the path to each repo. The user runs
`jj log -R /that/path`. This is simpler, more powerful, and requires zero
maintenance. If you find yourself typing it a lot, that is what shell aliases
are for. The tool should not absorb functionality that already exists in
another tool and that it cannot improve upon.

Drop `diff` and `log`. You save two commands and you save yourself from
having to track jj's evolving flag surface.

### `gc` is premature

The cache is a nice-to-have optimization for remote repos. The document says
cache entries are "not automatically deleted" and `gc` prunes unreferenced
ones. In practice, bare git clones are small relative to the working copies
you are creating. How many unique remote URLs will you realistically have --
ten? Twenty? This is not going to accumulate meaningful disk pressure.

If it ever does, `rm -rf .cache/repos` works. You do not need a command for
it. Drop `gc` and add it later if disk pressure actually becomes a problem.
One fewer command, one fewer concept.

## The three-state lifecycle is over-engineered

This is my biggest concern. You have three states: `active`, `inactive`, and
`archived`. The transitions are:

```
active -> inactive (clears ephemeral/)
inactive -> archived (clears artifacts/)
inactive -> active
archived -> active
```

And there is an explicit rule: no direct `active -> archived`. You must
deactivate first. This is the kind of rule that exists to make a state diagram
look clean. It does not serve the user.

Ask yourself: what does the user actually need? They need to know two things:

1. Is a VM attached right now? (This is already tracked by the `vm` field.)
2. Has this bench been put away, or is it still in play?

That is two states, not three: **open** and **shelved** (or whatever you want
to call them). The `ephemeral/` directory gets cleared when you shelve. Done.
If you want to reclaim more space, `bench destroy` exists. The intermediate
`inactive` state -- where you keep artifacts but not ephemeral -- is a
distinction that sounds useful in a design document but will never matter in
practice. Either you care about the bench's output (keep it) or you do not
(destroy it).

If you really want the option to discard artifacts without destroying the
bench, add a `--discard-artifacts` flag to whatever command shelves the bench.
Do not add an entire state to the lifecycle for it.

Three states means three commands (`activate`, `deactivate`, `archive`), a
state transition diagram that users must internalize, and rules about which
transitions are legal. Two states means one toggle command: `bench shelve` /
`bench unshelve`, or even just `bench close` / `bench open`. That is a
dramatically simpler mental model.

The constraint "deactivating a bench with a VM attached is an error" is
correct, but it also hints at the unnecessary complexity. If attaching a VM
to a shelved bench auto-activates it (which the doc already says it does),
then the state is really just a hint about intent, not a hard constraint the
system enforces meaningfully.

## The meta/data split is mostly fine, but the document over-explains it

The separation of `meta/` from `data/` is the right call -- metadata should
not be visible inside the VM. But the document spends a lot of words
justifying what is essentially: "we keep a TOML sidecar per bench so listing
is fast." That is a good design decision. It does not need three paragraphs
of justification. When a design decision is truly simple, it should be stated
simply, and the reader will nod.

## The `--repo` flag syntax is clever. That worries me

```
--repo /path/to/local/repo:rw
--repo https://github.com/org/docs.git:ro
--repo <source>:<mode>:<name>
```

This is a mini-DSL packed into a flag value. The colon-separated fields with
variable arity (two or three fields) mean the parser has to handle ambiguity:
what if a Windows path has a colon in it? What if a URL has a colon before the
port? You address the URL case implicitly by relying on the `://` prefix, but
this is still fragile.

More importantly, it requires the user to learn a syntax. Compare:

```
bench create my-feature \
  --repo /path/to/repo --rw \
  --repo https://github.com/org/docs.git --ro
```

Or separate flags:

```
bench create my-feature \
  --writable /path/to/repo \
  --readonly https://github.com/org/docs.git
```

Both are more "obvious" in the sense that a user can guess the syntax without
reading documentation. The colon-separated syntax requires reading the manual.
Redis commands never required reading the manual -- you could guess what
`SET key value` did.

I am not saying either of my alternatives is perfect, but the current syntax
optimizes for brevity at the cost of learnability. For a tool you use a few
times a day, learnability matters more than brevity.

## The readonly/writable directory split is good

This is one of the best decisions in the document. Using the directory
structure itself to communicate intent (`repos/readonly/` vs.
`repos/writable/`) is simple, visible, and requires no special tooling to
understand. An agent `ls`-ing `/bench/repos/` immediately understands the
contract. This is the kind of design I like -- the filesystem *is* the API.

## The merge command is correctly scoped but heavy

`bench merge` is the most complex command and it has real work to do, so some
complexity is justified. But three merge strategies (`rebase`, `squash`,
`merge`) on day one is probably too much. Pick one -- rebase is the right
default -- and ship it. Add strategies later when someone actually asks. You
are not building git; you are building a tool that gets agent work out of a
sandbox. The first version should do one thing well.

## Workspaces are under-specified in a way that will bite you

The document says agents create their own jj workspaces. The naming convention
is `<repo-name>-<agent-id>`. But the bench tool itself does not create or
manage workspaces -- this is delegated to the "bootstrap tooling (outside
the scope of this spec)."

This is fine architecturally, but it means `bench merge` requires the user to
know the workspace name, which was chosen by an agent following a convention
that is documented only as a suggestion. If the agent names it differently,
the user has to go spelunking. `bench status` should list discovered
workspaces, and `bench merge` should either auto-discover the workspace (when
there is only one) or present a menu. The current design makes the user track
a piece of information that the system already has.

## What I would ship as v1

If I were building this, here are the commands:

```
bench create <name>        # create a bench with repos and prompt
bench destroy <name>       # delete everything
bench list [<filter>]      # list benches, optional substring filter
bench status <name>        # detailed status including repo paths
bench attach <name> <vm>   # attach a VM (auto-opens if shelved)
bench detach <name>        # detach VM
bench shelve <name>        # mark as shelved, clear ephemeral
bench merge <name>         # export workspace changes to source repo
```

Eight commands. Two lifecycle states (open and shelved, with `attach` handling
the implicit unshelve). No `diff`, `log`, `search`, `gc`, `activate`,
`deactivate`, or `archive`. The `merge` command auto-discovers the workspace
when there is only one, and requires `--workspace` only when ambiguous.

This is a tool that a user can learn in five minutes by reading `bench --help`.
Every command does something that cannot be done another way. That is the bar.

## Summary

The core abstraction -- benches as persistent directories, VMs as attachable
compute -- is sound. It is a good idea, cleanly separated. But the design
has accreted features and states that a v1 does not need. The three-state
lifecycle, the jj wrapper commands, the colon-delimited repo syntax, and the
separate `search` command all add concepts without adding proportional value.

The best systems are not the ones where there is nothing left to add, but the
ones where there is nothing left to remove. This design has things left to
remove.

---

## Updates made to DESIGN.md

Most recommendations from this review were adopted:

1. **`search` merged into `list`.** `bench list` now accepts an optional
   positional `<filter>` argument for substring matching across bench names and
   descriptions. No separate `search` command.

2. **`diff` and `log` removed.** `bench status` prints repo paths; the user
   runs `jj log -R /that/path` directly. The spec no longer wraps jj.

3. **`gc` removed.** Cache entries are user-managed. `rm -rf .cache/repos/`
   is documented as sufficient.

4. **Three-state lifecycle reduced to two.** Only `active` and `shelved`.
   Shelving clears `ephemeral/`. No `inactive`, no `archived`, no
   `activate`/`deactivate`/`archive` commands. One toggle: `bench shelve`.
   Attaching a VM to a shelved bench implicitly activates it.

5. **Merge reduced to one strategy (rebase).** No `--strategy` flag. The
   target branch is not auto-advanced. The workspace is not auto-deleted.
   The result is left as a ref for user inspection.

6. **Workspace auto-discovery.** `bench merge` auto-discovers the workspace
   when there is only one writable repo with one workspace. `--repo` and
   `--workspace` are required only when ambiguous, with the command listing
   available options on error.

7. **Command count: 10** (vs. the suggested 8). The two additional commands
   beyond the suggested set are `bench fork` (reflink copy of an existing
   bench) and `bench sync` (pull upstream changes into bench copy). Both
   address real operational needs that cannot be met with existing tools.

8. **`--repo` flag syntax.** The colon-separated syntax was kept (option C
   from this review: terse syntax, parse from the right, reject ambiguous
   inputs with clear errors). Parsing rules are documented explicitly.
   Learnability concern remains a known tradeoff -- the spec includes example
   error messages that show the expected syntax when parsing fails.
