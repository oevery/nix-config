{
  description = "Home Manager configuration";

  inputs = {
    nixpkgs.url = "git+https://github.com/NixOS/nixpkgs.git?ref=nixos-26.05&shallow=1";
    nixpkgs-darwin.url = "git+https://github.com/NixOS/nixpkgs.git?ref=nixpkgs-26.05-darwin&shallow=1";
    # 按需为个别工具提供新版包，默认仍使用 26.05 稳定包集。
    nixpkgs-unstable.url = "git+https://github.com/NixOS/nixpkgs.git?ref=nixpkgs-unstable&shallow=1";
    home-manager = {
      url = "git+https://github.com/nix-community/home-manager.git?ref=release-26.05&shallow=1";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    sops-nix = {
      url = "git+https://github.com/Mic92/sops-nix.git?ref=master&shallow=1";
      inputs.nixpkgs.follows = "nixpkgs";
    };
    nix-darwin = {
      url = "git+https://github.com/nix-darwin/nix-darwin.git?ref=nix-darwin-26.05&shallow=1";
      inputs.nixpkgs.follows = "nixpkgs-darwin";
    };
    # 显式锁定 Homebrew 执行引擎，避免新 tap DSL 超前于 nix-homebrew 的内置版本。
    brew-src = {
      url = "github:Homebrew/brew/7.0.15";
      flake = false;
    };
    nix-homebrew = {
      url = "git+https://github.com/zhaofengli/nix-homebrew.git?ref=main&shallow=1";
      inputs.brew-src.follows = "brew-src";
    };
    homebrew-core = {
      url = "git+https://github.com/homebrew/homebrew-core.git?shallow=1";
      flake = false;
    };
    homebrew-cask = {
      url = "git+https://github.com/homebrew/homebrew-cask.git?shallow=1";
      flake = false;
    };
    # 第三方 Homebrew tap（例如 easytier-gui）。
    brewforge-chinese = {
      url = "git+https://github.com/Brewforge/homebrew-chinese.git?shallow=1";
      flake = false;
    };
    libracoder-kiri = {
      url = "git+https://github.com/libracoder/homebrew-kiri.git?shallow=1";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      nixpkgs-darwin,
      home-manager,
      nix-darwin,
      brew-src,
      nix-homebrew,
      homebrew-core,
      homebrew-cask,
      brewforge-chinese,
      libracoder-kiri,
      ...
    }@inputs:
    let
      flakeLock = builtins.fromJSON (builtins.readFile ./flake.lock);
      brewVersion = flakeLock.nodes.brew-src.original.ref;
      myLib = import ./lib { lib = nixpkgs.lib; };
      hosts = import ./hosts { inherit myLib; };
      systems = hostSystems hosts;
      configurationRevision = self.rev or self.dirtyRev or null;
      makeSpecialArgs = settings: {
        inherit inputs myLib configurationRevision;
        host = removeAttrs settings [ "system" ];
      };
      isDarwinSystem = system: system == "aarch64-darwin" || system == "x86_64-darwin";
      pkgsForSystem =
        system:
        if isDarwinSystem system then
          nixpkgs-darwin.legacyPackages.${system}
        else
          nixpkgs.legacyPackages.${system};
      darwinHosts = nixpkgs.lib.filterAttrs (_: settings: isDarwinSystem settings.system) hosts;
      hostSystems =
        hostSet: nixpkgs.lib.unique (map (settings: settings.system) (builtins.attrValues hostSet));
      darwinSystems = hostSystems darwinHosts;
      uniqueAttr =
        attrName: hostSet:
        let
          values = map (settings: settings.${attrName}) (builtins.attrValues hostSet);
        in
        assert nixpkgs.lib.assertMsg (
          builtins.all (name: builtins.isString name && name != "") values
          && builtins.length values == builtins.length (nixpkgs.lib.unique values)
        ) "${attrName} 必须是非空字符串，且不能与其他主机重复。";
        true;
      renderNamedOutputs =
        attrName: hostSet: transform:
        assert uniqueAttr attrName hostSet;
        nixpkgs.lib.mapAttrs' (_hostKey: settings: {
          name = settings.${attrName};
          value = transform settings;
        }) hostSet;

      darwinTaps = pkgs: {
        "homebrew/homebrew-core" = homebrew-core;
        "homebrew/homebrew-cask" =
          let
            cask = "Casks/s/serial-studio.rb";
            oldHash = "2fff443260660905c5628546ff9669b51c48608c8e6cda95b827de7d1026e378";
            newHash = "1684cb9eab9a04129d272d7aab8453774a35d4eed851dab18c0b2e541fece110";
            upstream = "${homebrew-cask}/${cask}";
          in
          # 上游重新构建了 4.2.3 的 macOS DMG；tap 修正摘要或升级版本后直接使用原始输入。
          if
            builtins.pathExists upstream
            && nixpkgs.lib.hasInfix "  version \"4.2.3\"\n  sha256 \"${oldHash}\"" (builtins.readFile upstream)
          then
            pkgs.applyPatches {
              name = "homebrew-cask-serial-studio-4.2.3";
              src = homebrew-cask;
              postPatch = ''
                substituteInPlace ${cask} --replace-fail '${oldHash}' '${newHash}'
              '';
            }
          else
            homebrew-cask;
        "brewforge/homebrew-chinese" = brewforge-chinese;
        "libracoder/homebrew-kiri" = libracoder-kiri;
      };

      mkHostModules = settings: [ ./home.nix ] ++ myLib.resolveHostModules settings "home";

      mkHome =
        settings:
        home-manager.lib.homeManagerConfiguration {
          pkgs = pkgsForSystem settings.system;
          extraSpecialArgs = makeSpecialArgs settings;
          modules = mkHostModules settings;
        };

      mkDarwin =
        settings:
        let
          enableDarwinGuiModules = builtins.elem "darwin/gui" settings.modules;
          pkgs = pkgsForSystem settings.system;
          localHomebrewTap = pkgs.stdenvNoCC.mkDerivation {
            pname = "homebrew-local";
            version = "1";
            src = ./homebrew/local;
            installPhase = ''
              mkdir -p "$out"
              cp -R . "$out"
            '';
          };
        in
        nix-darwin.lib.darwinSystem {
          system = settings.system;
          specialArgs = makeSpecialArgs settings;
          modules = [
            ./modules/darwin/nix-darwin/core.nix
            nix-homebrew.darwinModules.nix-homebrew
            {
              system.configurationRevision = configurationRevision;
              nix-homebrew = {
                enable = true;
                package = brew-src // {
                  name = "brew-${brewVersion}";
                  version = brewVersion;
                };
                # 只管理原生架构 Homebrew，不创建未使用的 Intel 前缀。
                enableRosetta = false;
                user = settings.username;
                autoMigrate = true;
                taps = darwinTaps pkgs // {
                  "oevery/homebrew-local" = localHomebrewTap;
                };
                # 只读管理 taps，避免 Homebrew 运行时改写 Tap 目录。
                mutableTaps = false;
              };
            }
            (
              { config, lib, ... }:
              {
                # 从同一份 tap 声明生成 Brewfile，信任策略独立于源清单。
                homebrew.taps = map (tap: {
                  name = lib.replaceStrings [ "/homebrew-" ] [ "/" ] tap;
                  trusted = tap == "oevery/homebrew-local";
                }) (builtins.attrNames config.nix-homebrew.taps);
              }
            )
            ./modules/darwin/nix-darwin/homebrew.nix
          ]
          ++ myLib.resolveHostModules settings "darwin"
          ++ nixpkgs.lib.optionals enableDarwinGuiModules [
            ./modules/darwin/nix-darwin/desktop.nix
            ./modules/darwin/nix-darwin/homebrew-gui.nix
          ]
          ++ [
            home-manager.darwinModules.home-manager
            {
              users.users.${settings.username}.home = "/Users/${settings.username}";

              home-manager = {
                useGlobalPkgs = true;
                useUserPackages = true;
                extraSpecialArgs = makeSpecialArgs settings;
                users.${settings.username} = {
                  imports = mkHostModules settings;
                };
              };
            }
          ];
        };

      homeConfigurations = renderNamedOutputs "homeConfigurationName" hosts mkHome;
      darwinConfigurations = renderNamedOutputs "darwinName" darwinHosts mkDarwin;
    in
    {
      inherit homeConfigurations;
      inherit darwinConfigurations;
      apps = nixpkgs.lib.genAttrs darwinSystems (system: {
        darwin-rebuild = {
          type = "app";
          program = "${nix-darwin.packages.${system}.darwin-rebuild}/bin/darwin-rebuild";
          meta = {
            description = "Run nix-darwin darwin-rebuild from this flake's nix-darwin input";
          };
        };
      });
      formatter = nixpkgs.lib.genAttrs systems (system: (pkgsForSystem system).nixfmt);
      checks = nixpkgs.lib.genAttrs systems (
        system:
        let
          systemHomeHosts = nixpkgs.lib.filterAttrs (_: settings: settings.system == system) hosts;
          systemDarwinHosts = nixpkgs.lib.filterAttrs (_: settings: settings.system == system) darwinHosts;
          homeChecks = nixpkgs.lib.mapAttrs' (_hostKey: settings: {
            name = "home-${settings.homeConfigurationName}";
            value = homeConfigurations.${settings.homeConfigurationName}.activationPackage;
          }) systemHomeHosts;
          darwinChecks = nixpkgs.lib.mapAttrs' (_hostKey: settings: {
            name = "darwin-${settings.darwinName}";
            value = darwinConfigurations.${settings.darwinName}.config.system.build.toplevel;
          }) systemDarwinHosts;
        in
        homeChecks // darwinChecks
      );
    };
}
