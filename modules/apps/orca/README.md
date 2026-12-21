# Orca 桌面端与独立 Server

Mac 执行 `drs` 后打开官方 `stablyai/orca/orca`。Homelab（Debian x86_64）执行 `hms` 后，用户服务 `orca-serve` 在 TCP 6768 接受私网连接，拒绝公网来源。局域网也能访问该端口。服务启动日志省略配对链接。

## 配对

在 Homelab 检查服务，按需要为 Mac 或手机生成配对信息。把示例中的地址替换成 Homelab 的 EasyTier 地址。

```sh
systemctl --user status orca-serve
orca-ide pair --address "EasyTier-IP"
orca-ide pair --mobile --address "EasyTier-IP"
```

在 Mac 添加远程服务器时粘贴链接，手机扫码连接。配对链接和二维码包含访问凭据，仅在受信设备间传递。连接失败时检查客户端到该地址的路由，并在 Homelab 查看 `journalctl --user -u orca-serve -n 50`。

## 复用现有 Agent

- 在远程终端执行 `command -v omp` 和 `omp --version`，确认使用用户 Nix profile 中的 OMP，再检查 Magpie 模型和项目 RSP Skills。保留 OMP 原生 MCP 配置，跳过 Orca 的 MCP 迁移和额外 CLI 安装。
- OMP 和 Codex 都可能发现 `~/.agents/skills`。首次设置时跳过额外 Skill 安装，在 Settings → Agents 核对 Agent status hooks。首次运行后检查普通 OMP、Codex 和 Multica 会话的 Skills、扩展和 Hooks，避免重复加载。
- Mac 用户 launchd 和 Linux 服务均设置 `ORCA_TELEMETRY_DISABLED=1`。在桌面端 Settings → Privacy 核对遥测设置。

## 更新

Mac 的官方 Tap 随 `flake.lock` 锁定，桌面应用支持自身更新。Linux 升级时同步更新 [package.nix](package.nix) 的版本和官方压缩包摘要，再构建并切换用户配置。systemd 负责异常重启，跳过 `--supervise` 和 `orca-ide serve service install`，避免客户端远程更新或重复注册服务。
