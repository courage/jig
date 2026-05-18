# Review of the Three-Tool Bench Proposal

I have read the proposal to split the monolithic bench CLI into three tools.
Here is what I think.

## The instinct is right but the execution overshoots

Splitting a tool that does too many things into smaller tools is the correct
instinct. The Unix tradition is clear: do one thing well. But the Unix
tradition also says not to multiply entities needlessly. You had one tool
with ten commands. Now you have three tools with eleven commands. The total
complexity did not decrease. You repackaged it.

The design cites my feedback. It says three focused tools, each doing one
thing, aligns with my critique. Let me be precise about what I actually
said. I said the system manages a directory and a TOML file. I said cut
fourteen commands to five. You cut to ten and then split those ten into
three bins and added one more. That is not what I meant.

## bench-index is not a tool

bench-index has two commands: `list` and `status`. It reads TOML files and
runs `jj log`. That is not a tool. That is two shell functions.

The justification says it must be separate because it is read-only and
should never block on a lifecycle operation. But read-only operations do
not need to acquire lifecycle locks in the first place. You do not need
process isolation to avoid taking a lock. You need to not take the lock.

The justification says it could become a daemon, or serve a web dashboard,
or do full-text search. These are hypothetical features for a tool that
does not exist yet. Do not split a tool today to accommodate features you
might want tomorrow. Split it when you actually need to. You will know more
then.

The justification says a tool that cannot write cannot corrupt. This is
true and also true of any well-written function that does not open files
for writing. The process boundary is not doing the safety work here. The
code is.

`bench list` and `bench status` should be subcommands of `bench`. They were
before. They should be again.

## vm-attach earns its separation

vm-attach is the one split I agree with. It manages symlinks and systemd
units. It needs privileges the other operations do not need. It holds a
global lock that has nothing to do with bench lifecycle locks. It does not
need jj or git. It has genuinely different dependencies and a genuinely
different failure domain.

Two commands, both doing exactly the right thing. `bind` and `unbind` are
good verbs. The tool name is descriptive. This is a clean separation.

But I would call it `bench-vm`, not `vm-attach`. The bench prefix makes it
discoverable. Tab-complete `bench-` and you see both tools. `vm-attach` on
its own tells you nothing about the bench system unless you already know
about the bench system.

## bench still has too many commands

With bench-index folded back in, bench has nine commands: create, fork,
destroy, shelve, activate, merge, sync, list, status. I said five. You are
at nine.

`shelve` and `activate` are a pair that manages whether the ephemeral
directory exists. I said in my first review: if you want to delete a
directory, delete a directory. You still have two commands and a state field
in your TOML file to express "I deleted the scratch space." And now you
added `activate` to undo the shelve. That is two commands to manage one
boolean about one directory.

Drop `shelve` and `activate`. Drop the state field from the TOML. If the
user wants to reclaim ephemeral space, `rm -rf` works. If you want a
convenience, make it a flag on some other command or a script. Do not put a
state machine in your metadata for housekeeping.

`merge` is still the most complex command. You reduced it from three
strategies to one, which is good. But it still adds a temporary remote,
fetches, rebases, and cleans up. It is four git operations behind a flag.
I said before: document the recipe. You did not. You kept the command.

I understand the argument that it is error-prone to do manually. But the
ceremony of adding and removing temporary remotes is something git should
do better, not something you should paper over. Your merge command will
break when jj or git changes behavior. The three-line shell recipe will
not, because the user can see exactly what is happening and adapt.

If you keep it, keep it. But acknowledge it is a convenience wrapper, not
a core operation. It should not be the reason you build a Rust binary
instead of a shell script.

That leaves: create, fork, destroy, list, sync, merge. Six commands. Maybe
five if you fold fork into create with a `--from` flag. That is closer to
what a tool that manages directories and TOML files should look like.

## The shared filesystem contract is fine

Three tools communicating through files and symlinks is the Unix way. The
ownership table is clear. The convention that bench writes metadata and
vm-attach writes symlinks, and neither writes what the other owns, is a
good contract. This is the part of the design that actually follows the
Unix philosophy.

But you do not need a formal "shared contract" section with an ownership
matrix for what is, in the end, two directories and a convention. The
contract is the directory layout. Document the directory layout once. That
is the contract.

## On the open questions

**Single binary vs. three.** Two binaries. `bench` for everything about
benches. `bench-vm` for VM binding. The busybox approach (one binary,
dispatch on argv[0]) is fine if you want a single install artifact, but
do not introduce `bench lifecycle create` and `bench index list` as
subcommand namespaces. That is the monolith with extra words.

**Naming.** `bench` and `bench-vm`. Not `bench-index` (which should not
exist). Not `vm-attach` (which hides the bench relationship).

**bench activate UX.** Drop both shelve and activate. The question
dissolves.

**Future bench-index capabilities.** When you need a daemon, build a
daemon. Do not pre-split your tool into a shape that accommodates a
daemon you have not built. You will design the daemon wrong anyway
because you do not yet know its requirements.

## Summary

The proposal correctly identifies that VM binding is a separate concern.
That split is earned. The bench-index split is not earned -- it is two
read-only commands that do not justify a separate binary, a separate
install, and a separate name to remember. Fold them back into bench.

The bench tool itself still carries complexity it should not. Shelve and
activate are a state machine for deleting a directory. Merge is a
multi-step git workflow that should be a documented recipe. The total
command count went up, not down.

Two tools: `bench` and `bench-vm`. The bench tool gets create, destroy,
fork, list, status, sync, and -- if you insist -- merge. Seven commands.
bench-vm gets bind and unbind. Two commands. Nine total instead of eleven.
No lifecycle states. No separate indexer.

The filesystem contract is sound. The ownership rules are clear. The
architecture is mostly right. But the design is still trying to be more
than it needs to be. Every command you add is a command you have to
maintain, test, document, and explain. The ones you leave out cost nothing
and prevent nothing -- the user has a shell and knows how to use it.
