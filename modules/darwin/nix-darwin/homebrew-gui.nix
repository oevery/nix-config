{ ... }:

{
  # macOS 下通过 Homebrew 管理的 GUI 和 App Store 应用。
  homebrew = {
    # 第三方 cask 需先在 flake.nix 中注册对应 tap。
    casks = [
      # 终端与开发。
      {
        name = "oevery/local/rex";
        greedy = true; # 与其他 latest 自建 cask 一起检查更新。
      }
      "dbx" # 轻量级数据库客户端。
      "zed" # 编辑器。
      "hbuilderx" # uni-app 开发 IDE。
      "wechatwebdevtools" # 微信开发者工具（小程序/公众号）。
      "reqable" # API 调试与代理抓包。
      "serial-studio" # 串口监控、数据可视化与记录。
      "iloader" # 用户友好的 iOS sideloader
      "android-studio" # Android 开发与模拟器。
      "libracoder/kiri/kiri" # 轻量级 Docker/容器运行时。
      # AI / 监控。
      # "codex" # OpenAI Codex 桌面编码代理。
      "chatgpt" # OpenAI ChatGPT 桌面应用。
      "workbuddy-cn" # 腾讯 WorkBuddy 国内版 AI 工作助手。
      "magpie" # AI Agent 模型网关与本地脱敏。
      "oevery/local/multica-desktop"
      "stats" # 菜单栏系统监控。

      # 效率工具。
      "tinycast"
      "mos" # 鼠标滚动增强。
      "alt-tab" # 窗口预览与快捷切换。
      "pixpin" # 截图与标注。
      "keka" # 压缩/解压 GUI 工具。
      "localsend" # 局域网跨设备文件传输。
      "monitorcontrol" # 外接显示器亮度/音量控制。

      # 浏览器。
      "google-chrome"
      "firefox"
      "115browser" # 115 浏览器/云盘。

      # 密码管理。
      "bitwarden"

      # 通讯协作。
      "wechat"
      "qq"
      "tencent-meeting" # 腾讯会议。
      "feishu" # 飞书。
      "lark" # Lark 国际版。
      "telegram"
      "readdle-spark" # Spark 邮件客户端。

      # 远程。
      "uuremote" # 网易 UU 远程桌面。
      "windows-app" # 微软远程桌面。
      {
        name = "oevery/local/ishell-pro";
        greedy = true; # version :latest 的自建 cask 需要 greedy 才会在 drs 时重新拉取。
      }
      {
        name = "brewforge/chinese/easytier-gui";
        trusted = true; # 仅信任当前使用的 EasyTier cask，不扩大到整个 Brewforge tap。
      }
      # 如遇“已损坏，无法打开”，确认来源可信后运行 unq "/Applications/<App>.app"，详见 docs/quarantine.md。

      # 媒体娱乐。
      "oevery/local/qysg" # 轻悦时光阅读器。
      "neteasemusic" # 网易云音乐。
      "obs" # 直播与录屏。
      "krita" # 数字绘画与分层图像编辑。
      "oevery/local/psd2live" # Live2D 模型制作与预览。
      "upscayl" # AI 图片放大工具。
      "iina" # 本地媒体播放器。
      "steam" # 游戏与 VTube Studio 等应用管理。

      # 办公软件。
      "wpsoffice" # 金山 WPS Office。
      "syncthing-app" # Syncthing 文件同步客户端。
      "onedrive" # OneDrive 文件同步客户端。

      # 知识管理。
      "obsidian" # 本地 Markdown 知识库。
    ];

    # 更适合通过 App Store 安装的应用。
    masApps = {
      "Xcode" = 497799835;
      "AndroMeld" = 6762439757; # Android 手机伴侣。
    };
  };
}
