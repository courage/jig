# Remaining Design Issues

Open issues from review feedback not yet addressed in DESIGN.md, in priority order.

## Priority 1: Correctness / Data Safety

### 1. Crash recovery during attach/detach sequence

If the bench tool is killed between steps (e.g., symlink updated but VM not
started, or VM stopped but symlink not removed), the system is left in an
inconsistent state that no current mechanism detects or repairs. The spec
handles "VM fails to start" but not "tool crashes mid-sequence."

Options: intent log (write intent before starting, clear on completion, recover
on next invocation), or reorder operations (write metadata before starting VM
and clean up on failure).

Sources: Dan Luu, Jessie Frazelle

### 2. Source repo locking during merge

Two concurrent `bench merge` calls targeting the same source repo will both
create temporary remotes (name collision solved via PID) but could race on the
rebase step -- both trying to rebase onto the same branch simultaneously. The
spec has no locking on the source repo side.

Source: Bryan Cantrill

### 3. Graceful shutdown on detach

When detaching a VM, what happens to an agent mid-`jj commit` or mid-`git`
operation? The spec says "stop the VM's systemd unit" without stating whether
ungraceful shutdown is acceptable (relying on git/jj crash recovery) or
defining a graceful protocol (signal agent, wait for quiescence, then stop).
Either choice is valid but one must be stated.

Source: Dan Luu

## Priority 2: Operational Reliability

### 4. systemd failure modes

The spec treats `systemctl stop/start` as reliable synchronous operations.
Unaddressed: stop timeouts (virtiofsd can hang on outstanding I/O), units
stuck in `deactivating` or `failed` states, restart loops, and how to verify
the unit reached `active (running)` after start. The spec should define
timeout behavior and what happens on non-zero exit from systemctl.

Sources: Bryan Cantrill, Jessie Frazelle

### 5. virtiofsd crash detection

If virtiofsd dies while the VM is running, the guest sees I/O errors on
`/bench`. The VM's systemd unit may still show `active`. `bench status` has no
way to detect this. The spec should say whether the virtiofsd service unit is
checked alongside the VM unit.

Sources: Bryan Cantrill, Jessie Frazelle

### 6. Consistency checking (`bench doctor`)

No mechanism to detect: orphaned data directories (data dir with no
corresponding TOML), orphaned metadata (TOML with no data dir), stale symlinks
pointing at destroyed benches, corrupt/truncated TOML files. The meta/data
split can get out of sync but there is no repair tool.

Source: Bryan Cantrill

## Priority 3: Operational Clarity

### 7. Structured logging / audit trail

No logging of state-mutating operations. No way to answer "who attached vm-3
at 2am?" or "when did this bench last have a VM?" Every state transition
(attach, detach, shelve, merge, destroy) should be logged with timestamp and
outcome. No `BENCH_LOG` env var or equivalent.

Sources: Bryan Cantrill, Mitchell Hashimoto, Jessie Frazelle

### 8. virtiofsd performance tuning guidance

No mention of virtiofsd thread pool size (critical for metadata-heavy git
workloads with concurrent agents). No mention of caching mode or why
`cache=auto` must not be changed to `cache=always` (breaks real-time host
visibility). No mention of DAX implications. Wrong tuning silently breaks core
functionality.

Source: Jessie Frazelle

### 9. UID mapping assumptions

The spec doesn't document what UID agents run as inside the guest, how that
maps to host UIDs, or that files created by agents will be owned by a specific
UID on the host. This will bite the first time file permission issues appear.

Source: Jessie Frazelle

### 10. Signal handling in CLI

If the user hits Ctrl-C during `bench attach` (between symlink update and VM
start), the tool leaves partial state. No mention of signal trapping or
cleanup handlers.

Source: Jessie Frazelle

## Priority 4: Usability / Polish

### 11. Reflink fallback is silent

`cp --reflink=auto` silently falls back to a full copy on non-btrfs. No
diagnostic output, no warning about the performance/space cliff. Also, `bench
status` disk usage reporting doesn't distinguish apparent vs. actual size on
btrfs (misleading with reflinks).

Sources: Dan Luu, Bryan Cantrill

### 12. Ephemeral cleanup on attach

`ephemeral/` is cleared on shelve but not on attach. Stale ephemeral data from
a previous VM session could confuse a new agent. Consider clearing on attach.

Source: Jessie Frazelle

### 13. jj concurrent access across virtiofs boundary

Host-side `jj log` reading repo state while agents write via virtiofs is
untested territory. jj's operation log is designed for single-user local
access. The spec should acknowledge this as a known risk rather than presenting
it as solved.

Source: Dan Luu

### 14. `--repo` flag syntax learnability

The colon-separated mini-DSL (`<source>:<mode>:<name>`) is documented clearly
but multiple reviewers flagged it as requiring reading the manual. The spec
addresses it with parsing rules and good error messages, but the usability
tension remains.

Sources: Antirez, Mitchell Hashimoto

### 15. Worked end-to-end example

No full lifecycle walkthrough showing create, attach, agent works, host
inspection, sync, merge, destroy. Would flush out spec gaps more effectively
than prose.

Source: Dan Luu
