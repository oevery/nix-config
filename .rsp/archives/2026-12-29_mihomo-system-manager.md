---
kind: "feature"
summary: "Linux 的 hms 按需授权，通过 System Manager 切换 Mihomo 服务。hmops 使用已部署的内核校验订阅，并区分待授权与激活失败。"
---

# Change: mihomo-system-manager

## Proposal

Linux 用户环境与管理员固定的 Mihomo 服务可能独立升级，导致订阅更新因版本不一致而失败。hms 现在先切换用户环境，再按需应用系统配置。mihomoctl 从已部署的服务确定订阅校验所用的内核。

## Spec

### MODIFIED

- Requirement: 扩展 design.md 的 Linux 装配边界，独立 Home Manager 与 System Manager 共用主机声明。仅已选的 Mihomo 进入系统配置。
- Requirement: 普通更新免提权。系统切换按需 sudo，非交互时禁止等待密码。取消或失败保留用户激活结果，报告系统阶段并允许重试。
- Requirement: 订阅校验使用已部署内核，保留运行及自启意图，拒绝外部 unit。切换失败时尝试恢复先前部署，恢复未完成时保留记录。

### Acceptance

#### Scenario: 用户环境先行升级
- GIVEN 管理员固定的旧服务仍在运行
- WHEN 新用户环境已激活但系统授权取消
- THEN 更新订阅仍使用原内核，重试切换后实际进程采用目标内核

#### Scenario: 重复激活
- GIVEN 当前部署符合目标
- WHEN 执行 hms 或 hmops sync
- THEN 系统阶段免 sudo，服务进程保持运行

#### Scenario: 失败或中断后的恢复
- GIVEN 上一代仍完整生效，或目标已经通过激活和服务检查
- WHEN 注册失败或切换中断后再次执行 hms
- THEN 保留完整部署，按记录核对运行及自启意图。失败仍报告失败，健康的原服务可继续管理，已生效的目标免重复激活及重启

## Design

沿用模块注册表和 release-26.05 的 systemd 声明与 generation 注册、激活。hms 在用户态判断是否需要授权，控制器复用现有锁、内核校验和重启检查。旧安装仅在确认归属后交接。系统产物随用户环境构建，hms 调用新 generation 的切换入口。控制器核对上游文件清单、服务标记及系统状态，保留中断恢复所需的上一代路径和启停意图。订阅和配置保留在主机数据目录。

恢复按实际注册、部署与运行状态决定需要执行的操作。目标激活和运行检查完成后，在原恢复记录里原子写入验证标记。重试只对有标记的目标复核并收尾，其余记录先恢复原部署。首次接管的备份在恢复前校验，清理完成后才删除恢复记录。并发 hms 跨授权窗口的版本竞争降为 P3，本次暂缓。

## Tasks

- [x] 装配 Linux systemConfigs 和 Mihomo unit，限定全局影响
- [x] 接入 hms、hmst 的按需授权，统一 hmops CLI 与 TUI 的待授权、激活失败回执
- [x] 统一内核来源，处理迁移、失败恢复和控制器互斥
- [x] 同步使用说明、设计边界和回归测试
- [x] 恢复时保留中断后手动停服意图、补载已放回的旧 unit，并避免注册失败重启健康原进程
- [x] 恢复变更前确认已加载 unit 的来源和覆盖项，保留部分切换恢复能力，避免重复注册、激活和重启

## Verify

### Required

- [x] 当前平台 flake check、全平台求值与系统产物检查
- [x] 控制器及 hmops 回归，覆盖恢复前拒绝外部 unit 和 drop-in、部分切换、启停意图及 CLI 和 TUI 的系统切换回执
- [x] 独立审查及独立验证
- [x] Linux 用户与系统配置构建，Debian 13 上运行 systemd-analyze verify 并检查 3 个 unit 与 5 个受管文件

### Optional

- [x] 在独立 Debian 13 系统上验证注册、激活、重启、回滚和恢复时的外部覆盖项保护
- [ ] 获得部署授权后验收 Homelab 首次接管、二次切换和重启

### Conclusions

- 虚拟机使用真实 systemd、System Manager 和 Mihomo。hmops 以普通用户运行，测试命令模拟 hms 返回 70 和 77。
- 虚拟机使用关闭 TUN 的测试配置。实际主机的交互式 sudo、代理网络和重启验收留待部署。
- 当 systemd 将目标 unit 标记为 `bad-setting` 时，来源检查会阻止自动回滚。此时需要管理员介入，订阅操作需等恢复完成。

## Blockers

None
