{
  inputs,
  pkgs,
  lib,
  ...
}:
let
  inherit (import ./packages.nix { inherit inputs pkgs lib; }) mihomo;
in
{
  systemd.services.mihomo = {
    description = "Mihomo system TUN";
    unitConfig.X-HomeManager-Mihomo = "1";
    after = [
      "network.target"
      "NetworkManager.service"
      "systemd-networkd.service"
      "iwd.service"
    ];
    # The controller preserves manual stops and replaces the process on kernel updates.
    restartIfChanged = false;
    serviceConfig = {
      Type = "simple";
      User = "root";
      LimitNOFILE = 1000000;
      CapabilityBoundingSet = [
        "CAP_NET_ADMIN"
        "CAP_NET_RAW"
        "CAP_NET_BIND_SERVICE"
      ];
      ExecCondition = "/usr/bin/test -s /var/lib/mihomo/config.yaml";
      ExecStart = "${lib.getExe mihomo} -d /var/lib/mihomo -f /var/lib/mihomo/config.yaml";
      ExecReload = "/bin/kill -HUP $MAINPID";
      Restart = "always";
      RestartSec = "5s";
      NoNewPrivileges = true;
      UMask = "0077";
      StandardOutput = "journal";
      StandardError = "inherit";
    };
  };
}
