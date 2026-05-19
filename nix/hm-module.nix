{ config, lib, pkgs, ... }:

let
  cfg = config.programs.jig;
  tomlFormat = pkgs.formats.toml { };

  # Filter out null values so we only write settings the user actually set.
  filteredSettings = lib.filterAttrs (_: v: v != null) cfg.settings;
  hasSettings = filteredSettings != { };
in
{
  options.programs.jig = {
    enable = lib.mkEnableOption "jig workbench manager";

    package = lib.mkPackageOption pkgs "jig" { };

    settings = {
      root = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "Jig root directory (maps to `root` in config.toml).";
      };

      mount_dir = lib.mkOption {
        type = lib.types.nullOr lib.types.str;
        default = null;
        description = "Mount directory (maps to `mount_dir` in config.toml).";
      };
    };

    enableBashIntegration = lib.mkOption {
      type = lib.types.bool;
      default = config.programs.bash.enable or false;
      defaultText = lib.literalExpression "programs.bash.enable";
      description = "Whether to enable Bash completions for jig.";
    };

    enableZshIntegration = lib.mkOption {
      type = lib.types.bool;
      default = config.programs.zsh.enable or false;
      defaultText = lib.literalExpression "programs.zsh.enable";
      description = "Whether to enable Zsh completions for jig.";
    };

    enableFishIntegration = lib.mkOption {
      type = lib.types.bool;
      default = config.programs.fish.enable or false;
      defaultText = lib.literalExpression "programs.fish.enable";
      description = "Whether to enable Fish completions for jig.";
    };
  };

  config = lib.mkIf cfg.enable {
    home.packages = [ cfg.package ];

    xdg.configFile."jig/config.toml" = lib.mkIf hasSettings {
      source = tomlFormat.generate "jig-config" filteredSettings;
    };

    programs.bash.initExtra = lib.mkIf cfg.enableBashIntegration ''
      if [[ -f "${cfg.package}/share/bash-completion/completions/jig" ]]; then
        source "${cfg.package}/share/bash-completion/completions/jig"
      fi
    '';

    programs.zsh.initExtra = lib.mkIf cfg.enableZshIntegration ''
      if [[ -f "${cfg.package}/share/zsh/site-functions/_jig" ]]; then
        source "${cfg.package}/share/zsh/site-functions/_jig"
      fi
    '';

    programs.fish.interactiveShellInit = lib.mkIf cfg.enableFishIntegration ''
      if test -f "${cfg.package}/share/fish/vendor_completions.d/jig.fish"
        source "${cfg.package}/share/fish/vendor_completions.d/jig.fish"
      end
    '';
  };
}
