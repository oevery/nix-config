"""Linux system activation, called under the same lock as subscription changes."""

import json
import os
import shutil
import signal
import stat
import subprocess
import tempfile
from pathlib import Path

from backend import (
    AUTOSTART,
    GCROOT,
    INSTALLED_UNIT,
    PROFILE,
    process_matches,
    profile_unit,
    registered,
    require_pinned_unit,
    unit_core,
)
from errors import ControlError
from paths import require_root_owned

BACKUP = INSTALLED_UNIT.with_name(".mihomo.service.before-system-manager")
STATE_FILE = Path("/var/lib/system-manager/state/system-manager-state.json")
MANAGED_FILES = {
    "/etc/systemd/system/mihomo.service",
    "/etc/systemd/system/system-manager.target",
    "/etc/systemd/system/sysinit-reactivation.target",
    "/etc/systemd/system/default.target.wants/system-manager.target",
    "/etc/tmpfiles.d/00-system-manager.conf",
}
FAILURES = (ControlError, OSError, subprocess.SubprocessError, KeyboardInterrupt)


def check_host(service):
    # The upstream engine probes userborn even when the Nix module is disabled.
    result = subprocess.run(
        [service.systemctl, "show", "userborn.service", "--property=LoadState", "--value"],
        capture_output=True, text=True, check=True,
    )
    if (result.stdout.strip() != "not-found" or Path("/var/lib/userborn").exists() or shutil.which("userborn")
            or ":/run/system-manager/sw/" in Path("/etc/passwd").read_text()):
        raise ControlError("检测到其他用户管理配置，拒绝切换系统服务。")


def profile_files(profile):
    manifest = json.loads((profile / "etcFiles/etcFiles.json").read_bytes())
    static = Path(manifest["staticEnv"])
    links = {}
    for directory, _, files in os.walk(static, followlinks=True):
        for name in files:
            source = Path(directory) / name
            links[str(Path("/etc") / source.relative_to(static))] = source.resolve()
    if set(links) != MANAGED_FILES or any(entry["mode"] != "symlink" for entry in manifest["entries"].values()):
        raise ControlError("系统文件超出 Mihomo 管理范围。")
    return links


def check_manager_state(*profiles, recovering=False):
    # Reconciliation also removes files and stops units absent from the next generation.
    allowed = []
    links = {}
    for profile in profiles:
        profile_unit(profile)
        services = json.loads((profile / "services/services.json").read_bytes())
        if set(services) != {"mihomo.service", "sysinit-reactivation.target", "system-manager.target"}:
            raise ControlError("System Manager 还管理其他服务。")
        allowed.append(services)
        for name, source in profile_files(profile).items():
            links.setdefault(name, set()).add(source)
    for name, sources in links.items():
        path = Path(name)
        if recovering and not os.path.lexists(path):
            continue
        if not path.is_symlink() or path.resolve() not in sources:
            raise ControlError(f"系统文件归属不一致：{path}。")
    try:
        if not STATE_FILE.exists():
            if not profiles or recovering:
                return set()
            raise ControlError("缺少 System Manager 激活记录。")
        state = json.loads(STATE_FILE.read_bytes())
        files = state["fileTree"]
        managed = set(files["files"])
        if not files["backedUpFiles"]:
            valid_files = managed <= MANAGED_FILES if recovering else managed == MANAGED_FILES
            # The engine can persist the file tree before it opens the system bus.
            if not state["services"] and not profiles and not managed:
                return managed
            if valid_files and (state["services"] in allowed or recovering and not state["services"]):
                return managed
    except (ValueError, KeyError, TypeError):
        pass
    raise ControlError("已有其他 System Manager 配置或状态异常，请先确认归属。")


def activate(profile):
    # Run the scripts via the generation's bin directory: they derive --store-path from $0.
    if not registered(profile):
        subprocess.run([profile / "bin/register-profile"], check=True)
    subprocess.run([profile / "bin/activate"], check=True)
    if not registered(profile):
        raise ControlError("System Manager 注册结果不一致。")
    if not INSTALLED_UNIT.is_symlink() or INSTALLED_UNIT.resolve() != profile_unit(profile):
        raise ControlError("System Manager 未安装目标 Mihomo 服务。")
    check_manager_state(profile)


def snapshot(service):
    state, pid = service.inspect()
    if state not in ("not-installed", "running", "stopped", "failed"):
        raise ControlError("Mihomo 正在切换状态，请稍后重试。")
    installed = state != "not-installed"
    if installed:
        service.require_managed(applying=True)
    elif os.path.lexists(INSTALLED_UNIT) or os.path.lexists(AUTOSTART):
        raise ControlError("已有未加载的 Mihomo 文件，请先确认来源。")

    previous = None
    if INSTALLED_UNIT.is_symlink():
        previous = str(PROFILE.resolve(strict=True))
    elif PROFILE.exists() or GCROOT.exists():
        raise ControlError("已有独立的 System Manager 部署，请先确认归属。")
    elif os.path.lexists(BACKUP):
        raise ControlError("发现未处理的旧服务备份。")

    if previous is None:
        check_manager_state()
        for path in MANAGED_FILES - {str(INSTALLED_UNIT)}:
            if os.path.lexists(path):
                raise ControlError(f"首次安装遇到已存在的系统文件：{path}。")
    return {
        "previous": previous,
        "target": str(service.profile),
        "legacy": installed and previous is None,
        "running": pid is not None,
        "pid": pid,
        "enabled": installed and service.autostart_enabled(),
    }


def save_pending(pending, before):
    with tempfile.TemporaryDirectory(dir=pending.parent) as directory:
        record = Path(directory) / "previous.json"
        record.write_text(json.dumps(before))
        os.replace(record, pending)


def reconcile(service, before, wait, *, target_unit=None):
    core = service.require_managed(applying=False)
    if service.autostart_enabled() != before["enabled"]:
        raise ControlError("Mihomo 开机自启状态发生变化。")
    resuming = target_unit is not None and before.get("verified", False)
    state, pid = service.inspect()
    if before["running"]:
        if resuming:
            restart = not pid or not process_matches(pid, core)
        else:
            previous = before["previous"]
            changed = target_unit is not None and (not previous or profile_unit(Path(previous)) != target_unit)
            restart = changed or not pid or pid != before.get("pid") or not process_matches(pid, core)
        if restart:
            service.restart()
            wait(service, pid)
        elif resuming:
            wait(service, None)
    else:
        if pid:
            # Boot autostart can bring the service back while recovery is pending.
            service.stop()
            state, _ = service.inspect()
        if state not in ("stopped", "failed"):
            raise ControlError("Mihomo 未保持停止状态。")
    service.require_managed(applying=True)
    if before["running"] and service.inspect()[0] != "running":
        raise ControlError("Mihomo 未能恢复运行。")
    if target_unit is not None and not resuming:
        # A changed PID alone could be an automatic restart under the old unit.
        save_pending(service.pending, {**before, "verified": True})


def undo_install(service, target, managed, legacy):
    links = profile_files(target)
    if STATE_FILE.exists():
        # The engine forgets a tracked path only when it removes the link itself.
        # A prior interrupted deactivation may already have unlinked some files.
        for name in managed:
            if not os.path.lexists(name):
                Path(name).symlink_to(links[name])
        # Use the engine directly: the convenience wrapper adds userborn to PATH.
        subprocess.run([target / "bin/system-manager-engine", "deactivate"], check=True)
    # An interrupted first activation can leave links before the engine saves state.
    for name, source in links.items():
        path = Path(name)
        if path.is_symlink() and path.resolve() == source:
            path.unlink()
        if os.path.lexists(path):
            raise ControlError(f"恢复后仍有系统文件冲突：{path}。")
    check_manager_state()
    for link in (PROFILE, GCROOT):
        if link.is_symlink() and link.resolve() == target:
            link.unlink()
    if legacy:
        os.replace(BACKUP, INSTALLED_UNIT)
    service.daemon_reload()


def recover(service, before, wait):
    target = Path(before["target"])
    previous = Path(before["previous"]) if before["previous"] else None
    profiles = [target, previous] if previous else [target]
    for link in (PROFILE, GCROOT):
        if os.path.lexists(link) and (not link.is_symlink() or link.resolve() not in profiles):
            raise ControlError("恢复期间检测到其他系统部署，已停止。")

    has_backup = before["legacy"] and os.path.lexists(BACKUP)
    if has_backup:
        require_pinned_unit(BACKUP)

    if before.get("verified") and service.deployed(target):
        reconcile(service, before, wait, target_unit=profile_unit(target))
        if has_backup:
            BACKUP.unlink()
        return

    service.require_unit_source(*(profile_unit(profile) for profile in profiles), recovering=True)
    if before["legacy"] and not has_backup:
        require_pinned_unit(INSTALLED_UNIT)
        service.daemon_reload()
    else:
        managed = check_manager_state(*profiles, recovering=True)
        if previous:
            try:
                installed = service.deployed(previous)
            except ControlError:
                installed = False
            if not installed:
                activate(previous)
        else:
            undo_install(service, target, managed, before["legacy"])
            if not before["legacy"]:
                return
    reconcile(service, before, wait)


def switch(service, config, validate, wait):
    if service.current():
        return
    check_host(service)
    pending = service.pending
    if require_root_owned(pending, stat.S_ISREG, missing_ok=True):
        before = json.loads(pending.read_bytes())
        recover(service, before, wait)
        pending.unlink()
        if service.current():
            return

    profile_files(service.profile)
    before = snapshot(service)
    target = profile_unit(service.profile)
    if not before["previous"] and not before["legacy"]:
        if any(p.name not in (".ctl.lock", "config.yaml") for p in config.parent.iterdir()):
            raise ControlError("已有未确认来源的 Mihomo 数据，请先核对。")
        if config.exists() and config.stat().st_size:
            raise ControlError("已有未确认来源的 Mihomo 配置，请先核对。")
    if require_root_owned(config, stat.S_ISREG, missing_ok=True):
        if config.stat().st_size:
            validate(config, unit_core(target))
    elif before["legacy"] or before["previous"]:
        raise ControlError("已部署服务缺少 Mihomo 配置。")
    else:
        config.touch(mode=0o644, exist_ok=False)

    # Registration precedes activation. A retry must also recover an interrupted registration.
    save_pending(pending, before)
    old_handler = signal.signal(signal.SIGINT, signal.SIG_IGN)
    try:
        if before["legacy"]:
            os.rename(INSTALLED_UNIT, BACKUP)
        activate(service.profile)
        reconcile(service, before, wait, target_unit=target)
    except FAILURES as error:
        try:
            recover(service, before, wait)
        except FAILURES:
            raise ControlError("系统切换和恢复均未完成，已保留恢复记录，请检查 systemd 后重试 hms。") from error
        pending.unlink()
        raise ControlError("系统配置切换失败，已恢复先前部署。") from error
    finally:
        signal.signal(signal.SIGINT, old_handler)
    if before["legacy"]:
        BACKUP.unlink()
    pending.unlink()
    print("Mihomo 系统配置已激活并验证。")
