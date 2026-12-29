{
  lib,
  pkgs,
  host,
  ...
}:

let
  switchScript =
    name: flags:
    pkgs.writeShellScriptBin name ''
      set -eu
      hc
      home-manager switch ${lib.escapeShellArgs flags} --flake "$HOME/.config/home-manager#${host.homeConfigurationName}"

      # Use the newly activated generation, even when this shell still has the old PATH.
      hook="$HOME/.local/share/home-manager/switch-system"
      if [ -e "$hook" ] || [ -L "$hook" ]; then
        exec "$hook"
      fi
    '';
in
lib.mkIf pkgs.stdenv.isLinux {
  home.packages = [
    (switchScript "hms" [ ])
    (switchScript "hmst" [ "--show-trace" ])
  ];

  programs.zsh.shellAliases = {
    sysup = "sudo apt update && sudo apt upgrade";
  };
}
