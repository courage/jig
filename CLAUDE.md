# CLAUDE.md

## Build & test

```bash
cargo build
cargo test              # unit + integration + property tests
cargo test --lib        # unit tests only
cargo test --test property  # property-based tests only
nix build               # full sandboxed build — run before committing
```

`nix build` runs tests inside the Nix sandbox (no HOME, no network, no
global config). Tests that pass under `nix develop`/`cargo test` can
still fail under `nix build` if they depend on the host environment
(e.g. a global gitconfig). Always verify with `nix build` before
treating a change as done.

## Design

Read `DESIGN.md` before making changes. It specifies the on-disk layout, lifecycle state machine, and invariants that the code must uphold. When in doubt about intended behavior, the design doc is authoritative.

## Testing practices

- Write unit tests for specific inputs and edge cases, especially boundary conditions (empty strings, `.`, `..`, paths with trailing slashes, etc.).
- Use **proptest** for property-based tests (`tests/property.rs`). Good candidates: roundtrip serialization, functions that must uphold invariants for all inputs (e.g. "result is never `.` or `..`"), and parsers.
- When adding proptest strategies for edge-case-sensitive code, use `prop_oneof!` to seed known problem inputs alongside random generation — pure random search can miss specific values like `"."`.
- Integration tests (`tests/integration.rs`) exercise the CLI end-to-end via `assert_cmd`.
- Tests must be hermetic: never rely on host environment (global gitconfig, HOME, network). Use `-c user.email=... -c user.name=...` flags or local repo config when tests need a git identity. Assert that subprocesses succeed rather than silently ignoring failures.

## Expert review personas

The `code-review/` and `reviews/` directories contain feedback written from the perspective of expert practitioners (e.g. Cantrill on systems design, Tolnay on Rust idioms, MacIver on property testing). Consult these when making design decisions in their areas of expertise.

## Code style

- `jj` (Jujutsu) is used for version control alongside git.
- Nix flake (`flake.nix`) manages the dev environment.
- Error handling uses a single `JigError` enum in `src/error.rs` — add variants there, don't use ad-hoc error types.
- Filesystem operations that need crash safety go through intent logs (`src/intent.rs`) and rollback guards (`src/fs.rs`).
