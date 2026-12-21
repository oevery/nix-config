{ ... }:

{
  # 无图形会话时保留 Portal 主服务，避免 Chrome 触发 GTK 后端并等待超时。
  xdg.configFile."xdg-desktop-portal/portals.conf".text = ''
    [preferred]
    default=none
  '';
}
