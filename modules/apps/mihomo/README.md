# 用 mihomoctl 管理 Mihomo

两端均运行支持 TUN 的系统服务；是否创建 TUN 和修改路由取决于现用配置。macOS 首次激活安装 root LaunchDaemon `org.nixos.mihomo` 和占位配置，不启动代理。Linux 由独立 Home Manager 提供控制器，`hms` 按需调用 System Manager 安装或更新 `mihomo.service`。`status`、`logs` 和 `probe` 不自动提权；服务管理、配置更新和私有订阅表访问使用 `sudo`，不会回退到用户态服务。脚本可用 `mihomoctl --non-interactive …` 禁止交互授权。

## 首次使用与订阅

1. 准备可信的 HTTPS **完整 Mihomo 配置**（含 `rules`），不是纯节点或 proxy-provider 订阅。把凭据管理器的输出通过管道交给 `mihomoctl subscription add 日常 --stdin`，不要把私密地址写进命令行。添加只登记，不下载、不切换。
2. `mihomoctl subscription list` 查看名称和 ID，`*` 表示当前项。`mihomoctl subscription use 日常` 或 `mihomoctl subscription use --id 1` 下载、校验并安装；成功才切换当前项。服务原本停止，应用后仍保持停止。
3. 检查监听端口、TUN、虚拟 IP 是否与 Clash Verge 或独立 EasyTier 冲突，再执行 `mihomoctl start`。用 `mihomoctl status` 查看服务，必要时用 `mihomoctl probe <TUN设备>` 验证该接口的一次 HTTPS 出口。

`mihomoctl config update` 刷新当前订阅。名称唯一；裸参数始终按名称解释，包括纯数字名称。`subscription remove 日常` 或 `subscription remove --id 1` 只允许删除非当前项；ID 递增，删除后不复用。`subscription list`、`subscription use` 和 `config update` 支持 `--json`，不输出订阅地址。

`mihomoctl subscription edit --id 1 --name 新名称` 原地改名。要更换地址，将凭据管理器的输出通过管道交给 `mihomoctl subscription edit --id 1 --stdin`；也可同时传 `--name` 改名。编辑保留 ID 和当前选择，只保存订阅记录。当前订阅的新地址在下次 `mihomoctl config update` 时使用，备用订阅的新地址在下次应用该项时使用。

`subscriptions.json` 归 root、权限 `0600`，含 `next_id`、`active_id` 和 `{id,name,url}` 列表。首次运行 `subscription` 子命令或 `config update` 时，旧 `config-source` 会导入为当前订阅 `default`，成功后才删除旧文件；迁移本身不下载、不重启、不改现用配置。两份记录冲突时会保留两者并报错。查看状态、启停服务和开机自启均不依赖订阅迁移。macOS 激活时仅将遗留的订阅地址文件收紧到 `0600`，不读取地址。

## 服务与日志

| 命令 | 语义 |
| --- | --- |
| `mihomoctl status [--json]` | 分开显示服务状态、配置和开机自启；无法判断时报告未知，不视作已停止。不读取订阅表或旧来源；没有公开摘要时显示「需授权查看」，JSON 保留 `active_id` 和 `source_set`，值均为 `null`。 |
| `mihomoctl start` / `stop` / `restart` | 操作当前服务，不改变开机自启。 |
| `mihomoctl reload` | 向正在运行的内核请求 `SIGHUP` 重载，不启动已停止的服务，也不下载或切换订阅。信号送达不等于配置已成功加载。 |
| `mihomoctl enable` / `disable` | 只修改开机自启。显式 `stop` 后不会被自动恢复；不改变下次开机设置。 |
| `mihomoctl logs -n 50` | 历史服务日志，内核停止后仍可查看已保留记录。 |
| `mihomoctl logs -f` | 显示最近记录后跟随，`Ctrl-C` 退出。 |
| `mihomoctl logs --live --level info` | 通过本机 controller 订阅 Clash 内核实时日志，无历史记录；可选 `debug/info/warning/error`。支持本地 Unix socket 或回环 HTTP，不向远端发送认证信息。连接失败可改查普通 `logs`。 |

Linux 的 stdout、stderr 均进入该 unit 的 journal，保留期和权限由系统管理。macOS 两路输出及自启辅助进程的错误写入 `/Library/Logs/Mihomo/mihomo.log`；新建文件允许本机 `admin` 组读取。每小时检查，达到 `10 MiB` 时 `copytruncate`，压缩保留 5 份，轮转时可能漏少量行。`logs -n` 按合并后的总行数读取，旧分流日志不会被拼接或删除。日志可能包含敏感信息；没有读取权限时由管理员决定是否提权。

Linux 由 systemd 监督内核，退出后间隔 5 秒重启，受 systemd 启动限速约束。服务以 root 运行，capabilities 限于 TUN/路由、原始套接字和低端口绑定。macOS 用本次开机的临时运行标记控制 launchd 的自动恢复；手动停止会撤掉标记并卸载任务。运行意图与持久的开机自启设置分离。

## 更新与恢复

更新使用 `mihomo -t` 校验候选文件。无实质变化（包括仅已知 Surgio 文件头生成时间变化）不重启；其他字节差异按变更处理。进程运行时应用变更会重启并检查新 PID 稳定性，**不等于流量已验证**。重启失败或切换期间按 `Ctrl-C` 会尝试恢复原配置与当前订阅，并分别报告服务恢复失败；不保证断电或 `SIGTERM` 下的跨文件事务。校验错误仅显示安全的阶段、类别或行号，不回显可能含凭据的配置片段。

数据位于 macOS `/Library/Application Support/Mihomo/` 或 Linux `/var/lib/mihomo/`。现用 `config.yaml` 沿用 `root:0644`，**本地用户可读取其中的节点凭据**，与私有订阅表是两种权限边界。不要与其他客户端共用可变目录；节点和规则 provider 按源配置各自的 `interval` 刷新。

## Linux 安装与升级

主机选用 `apps/mihomo` 后，系统配置和用户环境共用仓库的锁文件。普通用户执行 `hms`，只有系统切换阶段需要 sudo。首次从旧版升级时，旧 `hms` 只会激活新的用户环境，请再运行一次新版 `hms`。直接执行 `home-manager switch` 也只激活用户环境。

### 首次接入

在可承受代理短暂中断时操作。检查 `systemctl cat mihomo.service` 和 `mihomoctl status`，确认现用版本、运行及自启状态。可先在仓库根目录构建并查看系统产物。

```sh
profile=$(nix build --no-link --print-out-paths .#systemConfigs.oevery-homelab)
cat "$profile/services/services.json"
cat "$profile/etcFiles/etcFiles.json"
```

- 全新安装会创建数据目录和空配置。按首次使用流程添加订阅、应用配置，再自行决定启动和自启。
- 原模块安装的 `/etc/systemd/system/mihomo.service` 必须与 `/nix/var/nix/gcroots/mihomo-unit` 中的副本一致，且没有 drop-in 或待加载变更。授权后控制器暂存旧 unit，调用 System Manager 注册并激活新一代，按原运行状态重启并验证。订阅和配置继续使用原目录。
- 遇到其他来源的同名服务、其他自启依赖或独立的 System Manager 配置时，先核对归属。此集成需要独占 System Manager 的主机级状态。上游引擎可能触发 Userborn，因此发现已有 Userborn 服务、程序、账户状态或 System Manager 登录 shell 时，控制器会拒绝接管。

完成后检查 `mihomoctl status`、`systemctl show mihomo.service -p FragmentPath -p MainPID` 和自启状态。再次运行 `hms` 应跳过授权。确认运行和网络正常后，管理员可删除旧的专用 GC root 链接 `/nix/var/nix/gcroots/mihomo-unit`。新系统 generation 由 System Manager 保留。

### 日常切换与恢复

系统切换与订阅操作共用控制器锁。内核或 unit 有变化时，仅重启原本运行的服务。自启开关由 `mihomoctl enable` 和 `mihomoctl disable` 管理。手动 `reload` 发送 SIGHUP。订阅校验使用已部署的内核，运行时还会比对实际进程。

取消授权后，用户环境已更新，重试 `hms` 即可。注册、激活或重启失败时，控制器会报告失败并尝试恢复上一代或旧 unit。上一代仍完整生效时会保留原部署和健康进程。

切换中断后重试 `hms`。若恢复记录显示目标已通过验证且部署完整，控制器会核对自启状态，按记录恢复启停意图，再清理迁移备份和恢复记录。健康进程会继续运行。缺少验证标记时，先恢复原部署，再尝试切换。

若提示恢复未完成，保留 `/var/lib/mihomo/.system-switch`，检查 `systemctl status mihomo.service` 和 `mihomoctl logs`。若出现 `bad-setting`、外部 unit 或额外的 drop-in，请管理员先核对服务来源并处理异常，再重试 `hms`。应用旧版 Home Manager generation 后需同步核对系统版本。

切换中断后，仍可查询状态和日志。服务归属确认通过时可以执行 `mihomoctl stop`，控制器会记录停服意图，重试 `hms` 时继续保持停止。启动、重启、重载、自启设置及订阅操作需等恢复完成。查看订阅列表也可能触发旧数据迁移，因此同样需要等待。回滚时若原进程仍在运行且内核匹配，控制器会保留该进程。
