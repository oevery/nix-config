import json
import os
import re
import stat
import subprocess
from pathlib import Path

from errors import ControlError
from paths import require_root_owned

INSTALLED_UNIT = Path("/etc/systemd/system/mihomo.service")
PINNED_UNIT = Path("/nix/var/nix/gcroots/mihomo-unit/lib/systemd/system/mihomo.service")

PROFILE = Path("/nix/var/nix/profiles/system-manager-profiles/system-manager")
GCROOT = Path("/nix/var/nix/gcroots/system-manager-current")
AUTOSTART = INSTALLED_UNIT.parent / "multi-user.target.wants/mihomo.service"


def profile_unit(profile):
    try:
        services = json.loads((profile / "services/services.json").read_bytes())
        unit = Path(services["mihomo.service"]["storePath"])
        if "X-HomeManager-Mihomo=1" not in unit.read_text().splitlines():
            raise ControlError("该系统服务并非本模块生成。")
        return unit
    except (OSError, ValueError, KeyError, TypeError):
        raise ControlError("无法从系统 generation 确认 Mihomo 服务。") from None


def unit_core(unit):
    # Both the original pinned unit and the generated unit use this exact command.
    commands = [line for line in unit.read_text().splitlines() if line.startswith("ExecStart=")]
    match = re.fullmatch(
        r"ExecStart=(/nix/store/[a-z0-9]{32}-mihomo-[\w.+-]+/bin/mihomo)"
        r" -d /var/lib/mihomo -f /var/lib/mihomo/config\.yaml",
        "\n".join(commands),
    )
    if not match:
        raise ControlError("无法确认 Mihomo 启动命令和数据目录。")
    return match[1]


def registered(profile):
    return PROFILE.resolve() == profile and GCROOT.resolve() == profile


def require_pinned_unit(path):
    require_root_owned(path, stat.S_ISREG)
    if not PINNED_UNIT.is_file() or path.read_bytes() != PINNED_UNIT.read_bytes():
        raise ControlError("已安装的 unit 与管理员固定的产物不一致，拒绝操作。")


def process_matches(pid, core):
    return os.readlink(f"/proc/{pid}/exe") == core


class Backend:
    def __init__(self, settings):
        self.unit = settings["serviceName"]
        self.systemctl = settings["systemctlPath"]
        self.profile = Path(settings["systemProfile"])
        self.pending = Path(settings["controlDir"]) / ".system-switch"

    def run(self, *args, check=True, capture=False):
        return subprocess.run(
            [self.systemctl, "--system", "--no-pager", *args, "--", self.unit],
            check=check,
            capture_output=capture,
            text=True,
        )

    def inspect(self):
        result = self.run("show", "--property=LoadState,ActiveState,MainPID", capture=True, check=False)
        properties = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
        if properties.get("LoadState") == "not-found":
            return "not-installed", None
        if result.returncode or properties.get("LoadState") != "loaded":
            raise ControlError("无法查询 systemd 服务。")
        pid = properties.get("MainPID", "0")
        active_state = properties.get("ActiveState", "")
        if active_state == "active" and pid.isdecimal() and int(pid) > 0:
            return "running", int(pid)
        return {"inactive": "stopped", "failed": "failed", "activating": "starting",
                "deactivating": "stopping"}.get(active_state, "unknown"), None

    def require_unit_source(self, *units, recovering=False):
        result = self.run("show", "--all", "--property=Id,LoadState,FragmentPath,DropInPaths,NeedDaemonReload",
                          capture=True, check=False)
        props = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
        if result.returncode or props.get("Id") != self.unit or props.get("DropInPaths") != "":
            raise ControlError("未确认模块安装的 systemd unit；请检查 unit 来源和覆盖项。")
        # A switch can be interrupted between replacing the unit and daemon-reload.
        if recovering and props.get("LoadState") == "not-found" and props.get("FragmentPath") == "":
            return
        if props.get("LoadState") != "loaded" or (not recovering and props.get("NeedDaemonReload") != "no"):
            raise ControlError("未确认模块安装的 systemd unit；请检查 unit 来源、覆盖项及 daemon-reload。")
        if props.get("FragmentPath") not in {str(INSTALLED_UNIT), *map(str, units)}:
            raise ControlError("systemd 加载了其他来源的 Mihomo。")

    def require_managed(self, *, applying):
        if INSTALLED_UNIT.is_symlink():
            unit = profile_unit(PROFILE)
            if INSTALLED_UNIT.resolve(strict=True) != unit or GCROOT.resolve() != PROFILE.resolve():
                raise ControlError("服务与 System Manager 的部署记录不一致。")
            from switch import check_manager_state
            check_manager_state(PROFILE)
        else:
            require_pinned_unit(INSTALLED_UNIT)
            unit = INSTALLED_UNIT
        self.require_unit_source(unit)
        core = unit_core(unit)
        if applying and (pid := self.pid()) and not process_matches(pid, core):
            raise ControlError("运行中的 Mihomo 与已部署服务不一致，请检查系统切换状态。")
        return core

    def deployed(self, profile):
        if not registered(profile):
            return False
        if not INSTALLED_UNIT.is_symlink() or INSTALLED_UNIT.resolve() != profile_unit(profile):
            return False
        self.require_managed(applying=False)
        return True

    def current(self):
        return not self.pending.exists() and self.deployed(self.profile)

    def pid(self):
        return self.inspect()[1]

    def autostart_enabled(self):
        # Refuse startup dependencies outside the one link managed by this module.
        for base in (INSTALLED_UNIT.parent, Path("/run/systemd/system")):
            for link in base.glob("*/mihomo.service"):
                if link != AUTOSTART and link.parent.suffix in (".wants", ".requires", ".upholds"):
                    raise ControlError("存在其他 Mihomo 自启链接，请先确认来源。")
        result = self.run("show", "--property=WantedBy,RequiredBy,UpheldBy", capture=True)
        dependencies = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
        if (dependencies.get("RequiredBy") or dependencies.get("UpheldBy")
                or dependencies.get("WantedBy", "") not in ("", "multi-user.target")
                or (dependencies.get("WantedBy") and not AUTOSTART.is_symlink())):
            raise ControlError("其他 systemd 依赖也会启动 Mihomo，请先确认来源。")
        if INSTALLED_UNIT.is_symlink():
            if AUTOSTART.is_symlink() and AUTOSTART.resolve() == INSTALLED_UNIT.resolve():
                return True
            if not AUTOSTART.is_symlink() and not AUTOSTART.exists():
                return False
            raise ControlError("开机自启链接来源不明。")
        state = self.run("is-enabled", check=False, capture=True).stdout.strip()
        if state in ("enabled", "disabled"):
            return state == "enabled"
        raise ControlError("无法确定开机自启状态。")

    def start(self):
        self.run("start")

    def stop(self):
        if require_root_owned(self.pending, stat.S_ISREG, missing_ok=True):
            from switch import save_pending
            before = json.loads(self.pending.read_bytes())
            if before["running"]:
                before["running"] = False
                save_pending(self.pending, before)
        self.run("stop")

    def restart(self):
        self.run("restart")

    def reload(self):
        self.run("reload")

    def enable(self):
        enabled = self.autostart_enabled()
        if not INSTALLED_UNIT.is_symlink():
            self.run("enable")
            return
        if not enabled:
            AUTOSTART.parent.mkdir(mode=0o755, exist_ok=True)
            AUTOSTART.symlink_to(INSTALLED_UNIT)
        self.daemon_reload()

    def disable(self):
        enabled = self.autostart_enabled()
        if not INSTALLED_UNIT.is_symlink():
            self.run("disable")
        else:
            # systemctl disable can remove the manager-owned unit symlink as well.
            if enabled:
                AUTOSTART.unlink()
            self.daemon_reload()
        if self.autostart_enabled():
            raise ControlError("其他依赖仍会启动 Mihomo，请检查 systemd 配置。")

    def daemon_reload(self):
        subprocess.run([self.systemctl, "--system", "daemon-reload"], check=True)
