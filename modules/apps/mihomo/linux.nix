{
  inputs,
  pkgs,
  lib,
  host,
  ...
}:
let
  inherit
    (import ./packages.nix {
      inherit
        inputs
        pkgs
        lib
        host
        ;
    })
    ctl
    ;
in
{
  home.packages = [ ctl ];
  home.file.".local/share/home-manager/switch-system".source =
    pkgs.writeShellScript "switch-system" ''
      exec ${lib.getExe ctl} --switch-system
    '';
}
