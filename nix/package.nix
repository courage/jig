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
    installShellCompletion --cmd jig \
      --bash <($out/bin/jig completions bash) \
      --zsh  <($out/bin/jig completions zsh) \
      --fish <($out/bin/jig completions fish)
  '';
})
