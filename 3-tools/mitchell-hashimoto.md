# Design Review: Three-Tool Bench Split

**Reviewer**: Mitchell Hashimoto
**Document**: 3-tools/DESIGN.md (three-tool bench split)
**Date**: 2026-05-18

---

I appreciate the citation in the motivation section, but I want to be precise
about what I actually said. I wanted the help output to be digestible, not
necessarily fewer commands per binary. There's a difference. Grouped help
output on one tool with 10 commands is more digestible than three separate
tools with 11 commands total that the user has to discover independently. But
let me set that aside and evaluate this proposal on its own merits.

The core question is: does splitting into three tools make the user's life
better? I've been on both sides of this. Terraform started as one binary and
stayed that way. Vagrant was one binary with a plugin system. HashiCorp's
later tools (Waypoint, Boundary) were single binaries with subcommand groups.
We also shipped multi-binary systems (Consul + Consul Template, Vault + Vault
Agent). I have strong opinions about when splitting helps and when it hurts.

## The case for splitting is real but overstated

The spec makes a principled argument: these three concerns have different
failure modes, different cadences, and different dependencies. That's true.
But "different concerns" is not sufficient justification for "different
binaries." By that logic, `git` should be six tools: `git-refs`, `git-objects`,
`git-worktree`, `git-remote`, `git-index`, and `git-ui`. The concern
boundaries are just as clean. Git ships as one binary because the user's
mental model is "I'm working with git," not "I'm managing refs" or "I'm
manipulating objects."

The user's mental model here is "I'm working with benches." When they want to
create a bench and attach a VM, that's one conceptual action. When they want
to check on their benches, that's part of the same workflow. Forcing them to
remember which binary handles which part of "working with benches" is a tax
on every interaction.

The failure isolation argument is the strongest one. A bug in merge code
can't affect VM attachment if they're in different binaries. But this is an
implementation concern, not a UX concern. You get the same isolation from
well-structured modules within a single binary. Rust's type system and module
boundaries give you this for free. The only scenario where binary-level
isolation matters is if one tool is so unstable that you need to ship fixes to
it without touching the others. If that's your deployment model, say so --
but it's an unusual situation for a CLI tool that runs on one machine.

## Discoverability is the killer problem

Here's the scenario I keep coming back to. A new user installs `bench`. They
run `bench --help`. They see create, fork, destroy, shelve, activate, merge,
sync. They do not see list, status, attach, or detach.

They want to see their benches. They type `bench list`. It doesn't exist.
They type `bench ls`. Nothing. They type `bench --help` again, read more
carefully. Nothing about listing. They wonder if the tool is broken.

Eventually someone tells them about `bench-index`. They install it. They type
`bench-index list`. It works. They think: "Why wasn't that just `bench list`?"

This is not hypothetical. I've watched this exact failure mode play out with
multi-binary systems. Consul and Consul Template were separate tools because
they had different concerns (service mesh vs. template rendering). Users
constantly asked why template rendering wasn't just a Consul subcommand. We
eventually added `consul watch` and `consul template` as built-in alternatives
because the discoverability cost was too high.

The spec says users "learn the tools incrementally: bench-index for monitoring,
bench for lifecycle, vm-attach when they need VMs." This is backwards. Users
don't learn tools incrementally by binary. They learn workflows. The first
workflow is: create a bench, attach a VM, check status. That workflow
touches all three binaries. The user must know about all three tools from
minute one.

### The naming makes it worse

`bench`, `bench-index`, `vm-attach`. These names come from three different
naming conventions:

- `bench` is the noun (the thing you're managing)
- `bench-index` is noun-verb (bench + index, where "index" describes what it does)
- `vm-attach` is noun-verb (VM + attach, where the noun isn't even "bench")

A user who knows about `bench` has no reason to guess that `bench-index`
exists. The prefix overlap helps a little -- tab completion on `bench` might
show `bench-index` -- but `vm-attach` is in a completely different namespace.
There's nothing connecting it to the bench ecosystem.

If you're going to have multiple binaries, they need a shared prefix:
`bench`, `bench-index`, `bench-vm`. At minimum. But even then, the user has
to know to type the prefix and tab to discover the others.

Compare to how Terraform handles providers. Providers are separate binaries,
yes, but users never invoke them directly. `terraform plan` calls the AWS
provider transparently. The multi-binary architecture is invisible to the
user. That's the right way to decompose. The wrong way is to make the user
aware of the decomposition.

## Strong opinion: single binary, busybox style or just flat subcommands

The spec raises the single-binary question in the open questions section. I'll
give you my direct answer: **ship one binary with subcommands.** Not busybox
style. Just `bench` with all the commands.

Here's why.

Busybox-style dispatch (one binary, behavior determined by argv[0]) solves
the deployment problem (one artifact to install) but not the discoverability
problem. The user still has to know that `bench-index` and `vm-attach` are
valid names for the binary. You'd need symlinks or aliases, and those have to
be set up somehow. The user types `bench-index` and gets "command not found"
because the symlink wasn't created. Now you're debugging PATH issues instead
of using the tool.

A single binary with `bench list`, `bench status`, `bench attach`, `bench
detach` alongside `bench create`, `bench merge`, etc. gives you:

1. **One `--help` to rule them all.** The user sees every command. Use clap's
   `help_heading` to group them, which was my original recommendation:

   ```
   Lifecycle:
     create        Create a new bench
     fork          Duplicate a bench (reflink copy)
     destroy       Permanently delete a bench
     shelve        Shelve a bench (clears ephemeral/)
     activate      Activate a shelved bench
     merge         Rebase workspace changes into source repo
     sync          Pull upstream changes into bench repo copy

   Inspection:
     list          List benches with state and VM attachment
     status        Show detailed bench status and repo paths

   VM:
     attach        Attach a VM to a bench
     detach        Detach VM from a bench
   ```

   Eleven commands, three groups. Every command visible. The grouping
   communicates the same conceptual separation that the three-tool split
   tries to communicate, but without the discoverability cost.

2. **One shell completion setup.** Three tools means three completion scripts
   to install. The spec handwaves this with "each tool provides its own via
   `clap_complete`." That means the user runs three setup commands. Or you
   provide an install script that registers all three. Either way, it's
   friction. One binary means one `bench completions bash >> ~/.bashrc` and
   you're done.

3. **One thing to install, update, and reason about.** When you ship three
   binaries, you have version skew. What happens when `bench` is at v1.2 and
   `vm-attach` is at v1.1? The metadata format is the same, but does v1.1
   vm-attach understand the lock file changes in v1.2 bench? You can version
   them together (ship as a single package), but then why are they separate
   binaries?

4. **Internal module boundaries are sufficient.** You can have `bench::lifecycle`,
   `bench::index`, and `bench::vm` as separate Rust modules (or even
   separate crates in a workspace) with enforced boundaries. The `index`
   module never calls filesystem write functions. The `vm` module never
   imports jj-related code. Compile-time enforcement of the same boundaries
   you're trying to get through binary separation, without the UX cost.

The spec's argument about "bench-index could run as a long-lived daemon" is a
future hypothetical. If and when you build a daemon, that daemon can be a
separate binary called `bench-daemon` or `benchd`. Don't pay the UX tax now
for a feature that may never ship. YAGNI applies to tool decomposition just
as much as it applies to code.

## `bench activate` is the right call, but it reveals a deeper issue

The spec recommends Option A: vm-attach refuses to bind to a shelved bench,
and the user must explicitly activate first. This is the correct choice given
the three-tool split. But notice what happened: the split forced you to add a
command (`bench activate`) that didn't exist before, purely to work around the
fact that one tool can't write another tool's data. The original design had
implicit activation on attach. That was good UX. The split made it worse.

With a single binary, `bench attach` reads the metadata, sees the bench is
shelved, activates it (writing metadata), then creates the symlink and starts
the VM. One command, one conceptual action. The user's intent is "give me a
VM on this bench." The tool figures out the intermediate steps.

With three tools, the user must know the prerequisite graph: activate before
bind. This is exactly the kind of ceremony that makes tools feel bureaucratic
instead of helpful. It's the difference between a tool that works with you
and a tool that makes you work for it.

If you insist on three binaries, then vm-attach should shell out to `bench
activate` (Option B). Yes, it creates a runtime dependency. But the
alternative is making every user memorize a prerequisite sequence for a
common operation. Runtime coupling between cooperating tools is far less
harmful than cognitive coupling imposed on every user interaction.

But really, this is the strongest argument for a single binary. The fact
that you had to add a command and choose between "worse UX" and "runtime
dependency between tools" is a design smell. It means the decomposition
boundary is in the wrong place.

## Does bench-index need to exist at all?

Let me ask directly: what does the user gain from `bench-index` being
separate?

The spec lists four benefits:

1. **No lock contention.** This is an implementation detail. In a single
   binary, `bench list` simply doesn't acquire a lock. Read-only commands
   don't need locks regardless of which binary they're in. The lock discipline
   is per-command, not per-binary.

2. **Independent evolution.** This is speculative. You might build a daemon.
   You might build full-text search. You might not. Right now, `bench-index`
   has two commands: list and status. Extracting two commands into a separate
   binary because you might add more later is premature decomposition.

3. **Different deployment profile.** Same answer as above. When you need a
   daemon, build a daemon. Don't reorganize the CLI today for a daemon that
   doesn't exist.

4. **Safety.** "A tool that cannot write cannot corrupt" is a nice property,
   but `bench list` and `bench status` are read-only by specification, not
   by binary boundary. You can enforce this with code review, testing, and
   Rust's type system (pass `&Path` not `&mut File`). The compiler is a
   better enforcement mechanism than process isolation for this.

None of these benefits require a separate binary. All of them can be achieved
with module-level discipline in a single codebase. Meanwhile, the cost is
real: the user has to know that `bench list` doesn't exist and `bench-index
list` does. That's a papercut on every single session.

`bench list` and `bench status` are the two most frequently used commands in
the system. The spec says so: "Inspection is the most frequently used
operation." Making the most frequently used operations require a different
binary name than all the other operations is actively hostile to ergonomics.

## The daily workflow test

Here's the workflow from the spec's own "interaction patterns" section,
translated to what the user actually types:

```
# Start a new workstream
bench create my-feature --repo /path/to/repo:rw --prompt task.md
vm-attach bind my-feature vm-1

# Check progress (multiple times during the day)
bench-index list --verbose
bench-index status my-feature

# Merge and clean up
bench merge my-feature
vm-attach unbind my-feature
bench destroy my-feature
```

Count the cognitive context switches. The user types `bench`, then
`vm-attach`, then `bench-index` (twice), then `bench`, then `vm-attach`,
then `bench`. Seven commands, three binary names, four context switches
between binaries.

Now the same workflow with a single binary:

```
bench create my-feature --repo /path/to/repo:rw --prompt task.md
bench attach my-feature vm-1

bench list --verbose
bench status my-feature

bench merge my-feature
bench detach my-feature
bench destroy my-feature
```

Seven commands, one binary name, zero context switches. Every command starts
with `bench`. Muscle memory builds on the consistent prefix. Shell history
search with `ctrl-r bench` finds everything.

Also notice: `vm-attach bind` is two words for what was `bench attach` in the
original design. And `vm-attach unbind` versus `bench detach`. The original
names were better. They were bench-centric ("attach a VM to this bench") not
VM-centric ("bind this VM to something"). The user thinks in benches, not VMs.
The command vocabulary should reflect the user's mental model.

## Dry-run and preview -- still relevant

My original review called for `--dry-run` on merge and destroy. The original
design adopted `--dry-run` on merge, which is good. The three-tool spec
inherits this.

But I notice that the three-tool split introduces a new destructive operation
pattern: the multi-step "merge then unbind then destroy" sequence. In the
monolith, you could potentially add `bench merge --then-destroy` or similar
convenience flags. With three tools, composing destructive operations across
binaries requires scripting. The tools can't offer combined "preview the full
teardown sequence" because they don't know about each other.

This isn't a blocker, but it's another example of how the split reduces
composability within the tool's own command set. The tools compose through
the filesystem, which is elegant in theory, but it means you can't build
compound workflows within the tool itself. You push that composition to
shell scripts, which is fine for power users but a worse experience for
casual users.

## What I'd actually recommend

**Ship one binary with grouped subcommands.** This was my original
recommendation and nothing in this proposal changes it. The three-tool
split is well-reasoned from an engineering perspective but harmful from a
UX perspective. The engineering benefits (failure isolation, lock clarity,
privilege separation) are real but achievable through internal architecture.
The UX costs (discoverability, cognitive load, activation ceremony, version
skew, completion setup) are inherent to the multi-binary approach and cannot
be mitigated without undoing the split.

If there's a compelling operational reason for the split that I'm missing --
for example, if vm-attach needs to run as root and the other tools don't, and
you want to minimize the setuid surface -- then state that explicitly and I'd
weigh it differently. Privilege separation is a legitimate reason to split
binaries. But the spec doesn't make that case. It makes a modularity case,
and modularity doesn't require binary separation.

If you go ahead with three tools despite this feedback, here's what I'd fix:

1. **Rename vm-attach to bench-vm.** The shared `bench-` prefix is essential
   for discoverability. `bench<tab>` should show all three tools.

2. **Keep list and status in the main bench tool.** Move them from bench-index
   back to bench. They're the most-used commands. If bench-index wants to
   exist as an additional tool with extended features (daemon mode, search,
   indexing), fine, but `bench list` and `bench status` must work.

3. **Option B for activation.** Have vm-attach (or bench-vm) call `bench
   activate` when binding to a shelved bench. Do not make the user type two
   commands for one intent.

4. **Single package, version-locked.** Ship all three binaries in one
   package. Same version. Test them together. If they can't be installed
   independently, then what are you gaining from the binary separation?

5. **`bench` help should mention the other tools.** If the user types `bench
   --help`, it should include a "Related tools" section at the bottom:

   ```
   Related tools:
     bench-index   Query and inspect bench state (read-only)
     bench-vm      Manage VM-to-bench attachment
   ```

   This partially mitigates the discoverability problem, though it's a
   band-aid on a wound that shouldn't exist.

6. **Single completion registration.** Provide a `bench completions <shell>`
   command that emits completions for all three tools, not just bench itself.
   The user should not need to know about the other tools to get completions
   working.

## Things the spec gets right

I don't want to be entirely negative. There are genuine improvements here:

**The ownership table is excellent.** Defining who owns what resource, with
explicit read/write permissions, is exactly the kind of clarity that prevents
bugs. This table should exist regardless of whether you ship one binary or
three. It's a module boundary contract, and those are valuable even without
process isolation.

**Lock scope clarity improved.** The original design mixed per-bench and
global locks within one tool, which was underspecified. This spec makes lock
ownership explicit: bench holds per-bench locks, vm-attach holds the global
lock, bench-index holds no locks. This is cleaner. But again, this is an
internal architecture decision that doesn't require binary separation.

**The "what X does NOT do" sections are valuable.** Every tool has a negative
specification -- what it explicitly will not do. This is rare in specs and
incredibly useful. It prevents scope creep and makes the contract auditable.
Keep these regardless of the binary split decision.

**The interaction patterns section is honest.** Showing the actual command
sequences, including the multi-binary awkwardness, is the right way to
present a design. It lets reviewers (like me) evaluate the real user
experience rather than the idealized one.

## Summary

The three-tool split is a good architecture document masquerading as a good
UX decision. The concern separation is clean, the ownership model is clear,
and the lock strategy is well-defined. As an internal module decomposition,
I'd endorse it entirely.

As a user-facing tool boundary, it makes the daily experience worse. It
trades implementation elegance for user friction. The most common operations
(list, status, attach, detach) are scattered across three binaries. The most
common workflow (create, attach, check, merge, detach, destroy) requires
context-switching between all three. A new command had to be invented
(`bench activate`) solely to work around the split.

Build one binary. Structure it internally as three modules. Group the
commands in help output. Enforce the ownership boundaries through Rust's
module system. Ship the clean architecture without imposing its seams on
the user.

The user doesn't care about your module boundaries. They care about getting
their work done. Make that easy.
