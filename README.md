# jig

A workbench manager for VM-based development workflows.

## Problem

If you run coding agents (or do development work) inside VMs, you
quickly hit two problems:

1. **Orchestration is tedious.** Getting code into a VM, starting work,
   checking progress, and pulling results back out all involve too many
   manual steps.

2. **VMs are expensive to keep around.** You might have dozens of
   workstreams but only a handful of VMs. Each VM is a full machine with
   memory, CPU, and disk — you can't spin one up per task the way you
   would a container.

**jig** solves this by separating _what you're working on_ from _where the
work happens_. A jig is a directory on the host that holds everything a
workstream needs: source repos, task descriptions, and output artifacts.
A VM attaches to a jig on demand (via a shared filesystem), does its
work, and detaches. The jig keeps all state on disk between sessions, so
you can freely reassign VMs between tasks without losing progress.

## Usage

```bash
# Create a jig with a writable repo and a task prompt
jig create my-feature \
  --description "fix auth token bug" \
  --repo /home/user/repos/my-project:rw \
  --prompt prompt.md

# Attach a VM to start working
jig attach my-feature vm-1

# Check status
jig status my-feature

# Merge work back to the source repo on the host
jig merge my-feature

# Detach the VM so it can be reused elsewhere
jig detach my-feature

# Shelve the jig (clears scratch space, preserves repos and artifacts)
jig shelve my-feature
```

### Commands

| Command | Description |
|---------|-------------|
| `jig create <name>` | Create a new jig |
| `jig fork <src> <dst>` | Duplicate a jig (reflink on btrfs) |
| `jig destroy <name>` | Permanently delete a jig |
| `jig list [filter]` | List jigs, optionally filtered by name or state |
| `jig status <name>` | Show detailed status for a jig |
| `jig attach <jig> <vm>` | Attach a VM to a jig |
| `jig detach <jig>` | Detach a VM from a jig |
| `jig shelve <name>` | Shelve a jig (clear ephemeral data) |
| `jig merge <jig>` | Push jig changes back to the source repo |
| `jig sync <jig>` | Pull upstream changes into the jig's repo copy |
| `jig doctor [--fix]` | Check for and report inconsistencies |
| `jig completions <shell>` | Generate shell completions (bash/zsh/fish) |

All commands accept `--format json` for machine-readable output.

### Repo specification

Repos are specified as `<source>:<mode>[:<name>]`:

- **source**: absolute local path or remote URL
- **mode**: `rw` (writable) or `ro` (read-only)
- **name**: optional explicit name (derived from source if omitted)

```bash
--repo /home/user/repos/project:rw
--repo https://github.com/org/docs.git:ro
--repo /path/to/repo:rw:custom-name
```

## VM requirements

jig is deliberately unopinionated about how your VMs are built or run. It
couples to exactly two things:

1. **Each VM is managed by a systemd unit with a known name.** jig
   starts, stops, and queries VMs via units named
   `microvm@<vm-name>.service`. Any VM technology works — QEMU,
   cloud-hypervisor, firecracker, etc. — as long as there's a
   corresponding systemd service with that naming convention.

2. **Each VM mounts a host directory via a shared filesystem.** jig
   maintains a symlink directory on the host (default:
   `/var/lib/jig-mounts/`). Each symlink is named after a VM and points
   to whichever jig is currently attached. The VM's filesystem
   configuration mounts this path (typically via virtiofs or 9p) at a
   fixed guest mountpoint like `/jig`.

That's it. jig doesn't create VMs, configure networking, or manage
images. It assumes VMs already exist and are reachable by name.

### How it works on the host

When you run `jig attach my-feature vm-1`, jig:

1. Stops the VM if it's running (idempotent)
2. Points the symlink `/var/lib/jig-mounts/vm-1` at the jig's data
   directory (atomic swap via temp + rename)
3. Clears the jig's `ephemeral/` directory
4. Starts the VM — which boots and mounts the symlink path, now
   pointing at the new jig

When you run `jig detach my-feature`, jig stops the VM and removes the
symlink.

### What the VM sees

The VM's shared-filesystem mount exposes the jig contents at a fixed
path (e.g. `/jig`):

```
/jig/
  prompt.md            # Task description
  repos/
    writable/          # Repos the agent can modify
    readonly/          # Reference repos
  artifacts/           # Output directory
  workspaces/          # jj workspaces
  ephemeral/           # Scratch space (cleared on shelve)
```

The VM configuration is static — it always mounts from the same host
path. Switching which jig is attached just changes where the symlink
points, so no VM rebuild is needed.

### Example VM setup (NixOS + virtiofs)

If you use NixOS microVMs with virtiofs, the guest side looks something
like:

```nix
# In your VM's NixOS configuration
fileSystems."/jig" = {
  device = "jig";           # virtiofs tag
  fsType = "virtiofs";
};
```

And on the host, the microvm module would expose
`/var/lib/jig-mounts/<vm-name>` as a virtiofs share with tag `"jig"`.

Other combinations (QEMU + 9p, cloud-hypervisor + virtiofs, etc.) work
the same way — the specifics of the shared-filesystem plumbing are up to
you.

## Configuration

The jig tool reads `~/.config/jig/config.toml`:

```toml
root = "~/jigs"                       # where jigs live on disk
mount_dir = "/var/lib/jig-mounts"     # symlink directory for VM mounts
```

Settings can also be provided via environment variables (`JIG_ROOT`,
`JIG_MOUNT_DIR`) or CLI flags (`--root`, `--mount-dir`). Priority:
flag > env var > config file > default.

### NixOS module

A NixOS module is provided to create the mount directory and group:

```nix
{
  services.jig = {
    enable = true;
    mountDir = "/var/lib/jig-mounts";  # default
    group = "jig";                      # default
  };
}
```

### Home Manager module

For per-user configuration and shell completions:

```nix
{
  programs.jig = {
    enable = true;
    settings = {
      root = "~/jigs";
      mount_dir = "/var/lib/jig-mounts";
    };
    enableZshIntegration = true;  # or enableBashIntegration / enableFishIntegration
  };
}
```

## System requirements

- **Linux** (any distro — NixOS is not required, just convenient)
- **btrfs** (strongly recommended — enables instant reflink copies for `create` and `fork`)
- **git** and **jj** (Jujutsu) on the host
- **systemd** managing VM lifecycle

## Building

```bash
cargo build
cargo test
nix build         # full sandboxed build (recommended before committing)
```

## License

MIT OR Apache-2.0
