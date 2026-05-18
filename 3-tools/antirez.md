# Design Review: Three-tool jig split

I appreciate that this proposal exists because of my feedback. The document
says the split "directly addresses reviewer feedback" and cites my desire for
simplicity. So let me be honest about whether I think it delivered.

## The split does not make things simpler

The pitch is: three small tools, each doing one thing, each fitting on one
screen of `--help`. This sounds like Unix philosophy, and Unix philosophy
sounds like simplicity. But I think there is a confusion here between
*implementation* simplicity and *user* simplicity. They are not the same
thing.

The original monolith had 10 commands. This proposal has 11 (7 + 2 + 2).
That is more commands, not fewer. And the user now has to know that three
separate binaries exist, what each one does, and which one to reach for in a
given situation. That is three things to install, three `--help` outputs to
consult, three names to remember. The cognitive load went up, not down.

When I said the design needed simplicity, I meant fewer concepts for the
user to learn. Splitting the tool into three does not remove concepts -- it
adds one more: the split itself. Now the user must carry a mental map of
which concern lives in which binary. "I want to shelve this jig -- is
that `jig` or `vm-attach`? I want to check its status -- is that `jig`
or `jig-index`?" The original design had one answer to all of these: `jig`.

I have seen this pattern many times. Someone hears "do one thing well" and
splits a system into smaller pieces. But "one thing" is not defined by the
implementation topology. It is defined by the user's task. From the user's
perspective, managing jigs is *one thing*. The fact that it touches
metadata and symlinks and systemd internally is an implementation detail.
Docker does not make you run `docker-build`, `docker-run`, and
`docker-network` as separate binaries.

## jig-index is not pulling its weight

Two commands: `list` and `status`. That is it. The justification is four
bullet points about lock contention, independent evolution, deployment
profiles, and safety through read-only guarantees. Let me address each:

1. **Lock contention.** The original design already uses per-jig `flock`
   on the TOML file, and `list` reads metadata files that are atomically
   written via rename. There is no contention to solve. A `jig create`
   holding a per-jig flock does not block `jig list` from reading other
   TOML files. This is a solution looking for a problem.

2. **Independent evolution.** The document speculates about future features:
   full-text search, structured indexing, watch mode, daemon mode. These are
   features that do not exist and may never exist. You do not split a tool
   today to accommodate features you might want tomorrow. If you ever build
   a jig indexing daemon, *that* is the right time to make it a separate
   binary. Not now, when it has two commands.

3. **Deployment profiles.** "jig-index could run as a long-lived daemon
   with a cache, or serve a web dashboard." Could. It does not. It is a CLI
   with two commands. Ship what exists.

4. **Safety.** "A tool that cannot write cannot corrupt." This is true and
   elegant in theory. In practice, it means the user must type `jig-index`
   instead of `jig` when they want to read state. The safety guarantee
   could be achieved with an internal code-level separation without forcing
   it into the user interface. Plenty of safe tools have both read and write
   commands in the same binary.

Two commands is not a tool. It is two commands looking for a home. They
already had one: `jig list` and `jig status` in the original design.
Moving them to a separate binary creates friction (a new name to learn,
tab-completing a different prefix) without giving the user anything they did
not already have.

## jig activate is the wrong call

In my original review, I argued for two lifecycle states: active and shelved.
The updated monolith design adopted this. Attaching a VM to a shelved jig
implicitly activated it. Simple, obvious, one fewer step.

This proposal breaks that. Because vm-attach is now a separate tool that
cannot write metadata, attaching a VM to a shelved jig now fails. The user
must run `jig activate my-feature` first, then `vm-attach bind my-feature
vm-1`. Two commands instead of one. The document acknowledges this is a
regression ("adds a step") and frames it as a small cost for clean ownership
boundaries.

I disagree. The clean ownership boundary serves the developer of the tool,
not the user of the tool. The user wanted to attach a VM. Now they have to
perform a manual prerequisite that the old design handled automatically. And
we got a new command (`activate`) that only exists because the split created
a problem that did not exist before.

This is the pattern I am worried about: the split introduces a constraint
(vm-attach cannot write metadata), that constraint creates a UX regression,
and we fix the regression by adding another command. The net result is more
commands and a worse workflow.

The document even considers Option B (vm-attach shells out to `jig
activate`), which would preserve the original UX. But it rejects this
because it "introduces a runtime dependency between tools." Of course it
does -- because these tools *are* dependent. They operate on the same data,
they enforce related invariants, and users invoke them together in
sequences. Pretending they are independent by putting them in separate
binaries does not make them independent. It just makes the dependencies
implicit (filesystem conventions, error messages telling you to run the
other tool) instead of explicit (function calls in the same binary).

## The interaction patterns tell the real story

Look at the "Merge and move on" workflow:

```
jig merge my-feature
vm-attach unbind my-feature
jig destroy my-feature
```

Three commands, two different binaries, for one logical operation: "I am done
with this jig." In the original design, this was:

```
jig merge my-feature
jig detach my-feature
jig destroy my-feature
```

Same three commands, but one binary, one namespace, one conceptual tool.
The user does not have to context-switch between tools in the middle of a
workflow. That is simpler.

Now look at "Start a new workstream" when the jig was previously shelved:

```
jig activate my-feature
vm-attach bind my-feature vm-1
```

In the original design:

```
jig attach my-feature vm-1
```

One command versus two, one binary versus two. The original was better.

## vm-attach has a more reasonable case for separation

I will give the document credit here: vm-attach has a stronger argument for
being separate than jig-index does. It touches systemd, it might need
elevated privileges, it manages a different kind of resource (symlinks in a
system directory). If you told me the system had two tools -- `jig` for
everything else and `vm-attach` for VM binding -- I would think about it
seriously.

But the cost is still the `activate` problem. If vm-attach cannot write
metadata, you need the extra `activate` step. And if you solve that by
having vm-attach call `jig activate`, you have just proven they should be
one tool.

## The compose-through-filesystem argument

The document says the tools "compose through the filesystem, not through
function calls or IPC" and presents this as a feature. Filesystem-as-API is
a real pattern and it can be elegant. But here it is not composition -- it
is coordination. The tools need to agree on directory layouts, metadata
formats, lock file locations, symlink conventions, and a schema version
number. That is a tightly-coupled system distributed across three binaries.

When you have tightly-coupled components, putting them in one binary gives
you compile-time guarantees that the coupling is correct. Putting them in
three binaries gives you runtime failures when the coupling drifts. What
happens when jig updates the TOML schema and jig-index has not been
upgraded yet? What happens when the mount directory path changes in the
config but vm-attach reads an older config format? These are problems that
do not exist in a monolith.

The ownership table in the document is clear and well-thought-out. But
the fact that it needs to exist -- that you need a table specifying which
tool may read and which may write each resource -- is evidence of coupling
that would be better managed inside a single codebase.

## What I would actually ship

The same thing I said last time, almost exactly:

```
jig create <name>
jig destroy <name>
jig list [<filter>]
jig status <name>
jig attach <name> <vm>
jig detach <name>
jig shelve <name>
jig merge <name>
jig sync <name>
jig fork <name> <new>
```

Ten commands, one tool, one `--help`. Attach implicitly activates a shelved
jig. No `activate` command needed. Internal code organization can separate
lifecycle, inspection, and VM binding into different modules -- you get all
the implementation benefits of separation without any of the user-facing
costs.

If vm-attach genuinely needs to run with different privileges, make it a
single internal helper binary that `jig` calls. The user never types its
name. This is how `git` works -- there are dozens of internal binaries
(`git-upload-pack`, `git-receive-pack`, etc.) that the user never invokes
directly. The facade is one tool: `git`.

If jig-index someday becomes a daemon with caching and watch mode and a
web dashboard, *then* it earns its independence. Not before.

## Summary

This proposal takes a clean 10-command tool and splits it into three pieces
to solve problems that mostly do not exist yet (lock contention on read-only
operations, independent deployment of an indexer, privilege separation for
systemd). In exchange, it increases the command count to 11, adds a new
command (`activate`) that only exists to work around the split, requires
the user to learn three tool names instead of one, and replaces implicit
one-step workflows with explicit multi-step ones.

The implementation benefits are real but small. The user-facing costs are
small but constant -- they are paid on every session, every workflow, every
time someone new learns the system. Over time, constant costs dominate.

When I said the design needed simplicity, I meant: do less, not do the same
amount in more pieces. The monolith with 10 commands was already close to
right. Ship that. If the indexer or VM manager genuinely need independence
later, you will know because a real constraint will force the split -- not
because a design document argued it would be cleaner.
