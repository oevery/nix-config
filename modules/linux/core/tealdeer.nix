{ config, lib, ... }:

lib.mkIf config.programs.tealdeer.enable {
  # 直接下载上游提供的语言包，跳过从 zh_CN 推导出的无效请求。
  programs.tealdeer.settings.updates.download_languages = [
    "zh"
    "en"
  ];

  # 周更遇到临时网络故障时最多重试两次，持续失败仍由 systemd 报告。
  systemd.user.services.tldr-update = lib.mkIf config.services.tldr-update.enable {
    Unit = {
      StartLimitIntervalSec = 600;
      StartLimitBurst = 3;
    };
    Service = {
      Restart = "on-failure";
      RestartSec = 30;
      TimeoutStartSec = 120;
    };
  };
}
