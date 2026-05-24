{ lib, craneLib, installShellFiles, git, jujutsu }:

let
  src = craneLib.cleanCargoSource (craneLib.path ./..);
  commonArgs = {
    inherit src;
    strictDeps = true;
  };
  cargoArtifacts = craneLib.buildDepsOnly commonArgs;

  # Lint gate. Runs clippy over all targets and turns every warning into an
  # error — this is what makes dead code fatal (the `dead_code` lint is only a
  # warning by default, so without `--deny warnings` it never fails a build).
  # Shares `cargoArtifacts` with the package, so it adds no extra dep compile.
  clippy = craneLib.cargoClippy (commonArgs // {
    inherit cargoArtifacts;
    cargoClippyExtraArgs = "--all-targets --all-features -- --deny warnings";
  });
in
craneLib.buildPackage (commonArgs // {
  inherit cargoArtifacts;

  # `clippy` is a build input purely to force it into the build closure: if
  # clippy reports any warning the check derivation fails, so `nix build` of
  # the package fails too. It contributes nothing to the output. Running
  # `nix build` before committing (see CLAUDE.md) now blocks on dead code and
  # clippy lints.
  nativeBuildInputs = [ installShellFiles clippy ];
  # `jujutsu` (jj) is needed by the jj-colocated integration tests: `jig create`
  # runs `jj git init --colocate` on writable repos, and the merge/destroy
  # visibility boundary depends on `jj git export`. Without jj on PATH in the
  # sandbox those paths short-circuit and go untested.
  nativeCheckInputs = [ git jujutsu ];

  preCheck = ''
    export HOME=$(mktemp -d)
  '';

  postInstall = ''
    export HOME=$(mktemp -d)
    export JIG_ROOT="$HOME/jigs"
    # Generate dynamic completion registration scripts.
    # COMPLETE=<shell> causes CompleteEnv to emit a registration snippet
    # that tells the shell to call the binary itself for completions.
    installShellCompletion --cmd jig \
      --bash <(COMPLETE=bash $out/bin/jig) \
      --zsh  <(COMPLETE=zsh  $out/bin/jig) \
      --fish <(COMPLETE=fish $out/bin/jig)
  '';
})
