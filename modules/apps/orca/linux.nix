{
  config,
  lib,
  pkgs,
  ...
}:

let
  orca = pkgs.callPackage ./package.nix { };
  taskPath = lib.concatStringsSep ":" [
    "${config.home.profileDirectory}/bin"
    "${config.home.homeDirectory}/.local/bin"
    "${config.xdg.dataHome}/mise/shims"
    "/nix/var/nix/profiles/default/bin"
    "/usr/local/bin"
    "/usr/bin"
    "/bin"
  ];
in
{
  home.packages = [ orca ];

  systemd.user.services.orca-serve = {
    Unit.Description = "Orca 远程开发服务";
    Service = {
      # 由 systemd 重启进程，避免 --supervise 启用客户端远程升级。
      ExecStart = "${orca}/bin/orca-ide serve --no-pairing --port 6768 --refuse-public";
      Environment = [
        "PATH=${taskPath}"
        "ORCA_TELEMETRY_DISABLED=1"
      ];
      Restart = "on-failure";
      RestartSec = 10;
      TimeoutStopSec = 90;
      KillMode = "process";
    };
    Install.WantedBy = [ "default.target" ];
  };
}
