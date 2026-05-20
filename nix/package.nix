{ lib, craneLib, installShellFiles, git }:

let
  src = craneLib.cleanCargoSource (craneLib.path ./..);
  commonArgs = {
    inherit src;
    strictDeps = true;
  };
  cargoArtifacts = craneLib.buildDepsOnly commonArgs;
in
craneLib.buildPackage (commonArgs // {
  inherit cargoArtifacts;

  nativeBuildInputs = [ installShellFiles ];
  nativeCheckInputs = [ git ];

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
