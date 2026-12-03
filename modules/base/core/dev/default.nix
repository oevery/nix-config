{
  pkgs,
  host,
  inputs,
  lib,
  ...
}:

let
  unstable = inputs.nixpkgs-unstable.legacyPackages.${pkgs.stdenv.hostPlatform.system};
  # 2026.12.2 修复了 macOS 上访问 Sigstore 时的 TLS 协商失败。
  minimumMiseVersion = "2026.12.2";
  misePackage =
    if lib.versionAtLeast unstable.mise.version minimumMiseVersion then
      unstable.mise
    else
      unstable.mise.overrideAttrs (
        final: _: {
          version = minimumMiseVersion;
          src = unstable.fetchFromGitHub {
            owner = "jdx";
            repo = "mise";
            tag = "v${final.version}";
            hash = "sha256-p3X7UW/d4jzUqgce7XdpAU6GCRr/18uujXYFqkkJ+Ng=";
          };
          cargoHash = "sha256-2KtJQ5Jwt+zVUZuMcaljDJuKPApiOlTpyftCDRJ7HWE=";
          doCheck = false;
        }
      );
in
{
  home.packages = with pkgs; [
    # 跨平台 CLI 统一交给 Nix 管理。
    sqlite
    android-tools # adb / fastboot。
    cmake # 原生模块和桌面应用构建工具。
    ninja # CMake 等构建系统使用的构建执行器。
    ccache # C/C++ 编译缓存，减少重复编译耗时。
    pkg-config # 本地库编译参数发现工具。

    nixd # Nix 语言服务器。
    nixfmt # Nix 格式化工具。
  ];

  programs.git = {
    enable = true;
    settings = {
      init.defaultBranch = "main";
      pull.rebase = true;
      color.ui = "auto";
      # Home Manager 中 `pager` 需放在 `core` 下。
      core = {
        pager = "delta";
      };

      interactive = {
        diffFilter = "delta --color-only --paging=never";
      };

      # 确保 Git 使用由 Nix 管理的 gpg 二进制，避免签名失败。
      gpg = {
        program = "${pkgs.gnupg}/bin/gpg";
      };

      delta = {
        navigate = true;
        paging = "auto";
        "syntax-theme" = "TwoDark";
        "line-numbers" = true;
      };
    };
  };

  programs.gh = {
    enable = true;
    settings = {
      git_protocol = "https";
      prompt = "enabled";
      aliases = {
        co = "pr checkout";
        pv = "pr view";
        rv = "repo view --web";
      };
      spinner = true;
    };
  };

  # 由 GPG 模块安装 gnupg，确保 gpg 与 gpg-agent 来自同一包集。
  programs.gpg.enable = true;

  services.gpg-agent = {
    enable = true;
    enableZshIntegration = true;
    # 按主机的实际交互环境选择，不以包是否存在判断图形会话。
    pinentry.package = pkgs.${host.pinentryPackage};
    defaultCacheTtl = 10800;
    maxCacheTtl = 86400;
  };

  programs.direnv = {
    enable = true;
    nix-direnv.enable = true;
    enableZshIntegration = true;
    mise = {
      enable = true;
      package = misePackage;
    };
    config.global.warn_timeout = "1m";
  };

  programs.mise = {
    enable = true;
    package = misePackage;
    enableNushellIntegration = true;
    enableZshIntegration = true;
    globalConfig = {
      settings = {
        disable_backends = [
          "asdf"
          "vfox"
        ];
        github.credential_command = "gh auth token";
        npm.package_manager = "pnpm";
        pipx.uvx = true;
      };
      tools = {
        # mise 自身辅助工具。
        usage = "latest";
        pitchfork = "latest";

        # 独立 CLI 工具。
        rtk = "latest";

        # Java 工具链。
        java = "temurin-21";
        maven = "latest";

        # Node.js 工具链。
        node = "lts";
        pnpm = "latest";
        "npm:@antfu/ni" = "latest";
        "npm:@jackwener/opencli" = "latest";
        "npm:@larksuite/cli" = "latest";
        "npm:@playwright/mcp" = "latest";
        "npm:@upstash/context7-mcp" = "latest";
        "npm:@dbx-app/cli" = "latest";
        "npm:@dbx-app/mcp-server" = "latest";
        "npm:sfw" = "latest";

        # Python 工具链。
        python = "3.14";
        uv = "latest";
        "pipx:docling" = {
          version = "latest";
          uvx_args = "--with rapidocr-onnxruntime";
        };

        # Rust 工具链由 mise 调用用户目录中的 rustup 管理，首次安装时自动初始化。
        rust = "latest";
      };
    };
  };

  # `ni` 默认使用 pnpm。
  home.file.".nirc".text = ''
    defaultAgent=pnpm
    globalAgent=pnpm
    runAgent=node
    useSfw=true
  '';
}
