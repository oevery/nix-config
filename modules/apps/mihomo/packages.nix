{
  inputs,
  pkgs,
  lib,
  host ? null,
  ...
}:
let
  mihomo = inputs.nixpkgs-unstable.legacyPackages.${pkgs.stdenv.hostPlatform.system}.mihomo;
  state = "/var/lib/mihomo";
  linuxCtl = pkgs.callPackage ./ctl {
    stateDir = state;
    configFile = "${state}/config.yaml";
    serviceName = "mihomo.service";
    systemProfile = inputs.self.systemConfigs.${host.homeConfigurationName};
  };
  label = "org.nixos.mihomo";
  stateDir = "/Library/Application Support/Mihomo";
  logDir = "/Library/Logs/Mihomo";
  runMarker = "/private/var/run/${label}.running";
  configFile = "${stateDir}/config.yaml";
  placeholder = pkgs.writeText "mihomo-placeholder.yaml" ''
    mode: rule
    log-level: warning
    port: 0
    socks-port: 0
    redir-port: 0
    tproxy-port: 0
    mixed-port: 0
    allow-lan: false
    external-controller: ""
    tun:
      enable: false
    dns:
      enable: false
  '';
in {
  inherit mihomo label stateDir logDir runMarker configFile placeholder;
  ctl = if pkgs.stdenv.isLinux then linuxCtl else pkgs.callPackage ./ctl {
    inherit stateDir configFile logDir runMarker;
    mihomoPath = lib.getExe mihomo;
    serviceName = label;
    placeholderPath = "${placeholder}";
  };
}
