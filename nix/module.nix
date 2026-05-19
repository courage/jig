{ config, lib, pkgs, ... }:

let
  cfg = config.services.jig;
in
{
  options.services.jig = {
    enable = lib.mkEnableOption "jig workbench manager";

    package = lib.mkPackageOption pkgs "jig" { };

    mountDir = lib.mkOption {
      type = lib.types.path;
      default = "/var/lib/jig-mounts";
      description = "Directory for VM mount symlinks.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "jig";
      description = "Group owning the mount directory.";
    };
  };

  config = lib.mkIf cfg.enable {
    users.groups.${cfg.group} = { };

    environment.systemPackages = [ cfg.package ];

    systemd.tmpfiles.rules = [
      "d ${cfg.mountDir} 0775 root ${cfg.group} - -"
    ];
  };
}
