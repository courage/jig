{
  description = "jig -- workbench manager";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = {
    self,
    nixpkgs,
    crane,
    flake-utils,
    ...
  }:
    {
      nixosModules.default = import ./nix/module.nix;
      homeManagerModules.default = import ./nix/hm-module.nix;

      overlays.default = final: _prev: {
        jig = final.callPackage ./nix/package.nix {
          craneLib = crane.mkLib final;
        };
      };
    }
    // flake-utils.lib.eachDefaultSystem (system: let
      pkgs = import nixpkgs {
        inherit system;
        overlays = [ self.overlays.default ];
      };
      craneLib = crane.mkLib pkgs;
    in {
      packages.default = pkgs.jig;

      devShells.default = pkgs.mkShell {
        packages = with pkgs; [
          rustup
        ];

        shellHook = ''
          echo "Rust development environment loaded!"
        '';
      };
    });
}
