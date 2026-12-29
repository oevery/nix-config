import contextlib
import fcntl
import gzip
import importlib.util
import io
import json
import os
import shlex
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from unittest.mock import patch

SOURCE = Path(__file__).resolve().parents[1] / "ctl"
sys.path.insert(0, str(SOURCE))
import launchd
import systemd
from errors import ControlError


class ControllerTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.config = self.root / "config.yaml"
        self.config.touch()
        self.registry = self.root / "subscriptions.json"
        self.responses = {}
        self.unit = self.root / "mihomo.service"
        self.pinned = self.root / "pinned.service"
        self.core = "/nix/store/" + "a" * 32 + "-mihomo-1.0/bin/mihomo"
        for path in (self.unit, self.pinned):
            path.write_text(f"[Service]\nExecStart={self.core} -d /var/lib/mihomo -f /var/lib/mihomo/config.yaml\n")
        self.fragment = self.unit
        self.drop_ins = ""
        self.restarts = []
        self.pid = 0
        self.reject_restart = False
        self.calls = []
        settings = {"stateDir": str(self.root), "configFile": str(self.config), "controlDir": str(self.root),
                    "placeholderPath": None, "serviceName": "mihomo.service", "systemctlPath": "systemctl",
                    "curlPath": "curl", "mihomoPath": "core", "logDir": str(self.root),
                    "systemProfile": str(self.root / "target"), "runMarker": str(self.root / "running"),
                    "sudoPath": "/fixture/sudo", "pythonPath": "/fixture/python"}
        (self.root / "settings.json").write_text(json.dumps(settings))
        entry = self.root / "cli.py"
        shutil.copyfile(SOURCE / "mihomoctl.py", entry)
        spec = importlib.util.spec_from_file_location("fixture_cli", entry)
        if spec is None or spec.loader is None:
            self.fail(f"Could not load CLI fixture from {entry}")
        self.cli = importlib.util.module_from_spec(spec)
        self.enterContext(patch.dict(sys.modules, backend=systemd))
        spec.loader.exec_module(self.cli)
        self.addCleanup(os.umask, os.umask(0o077))
        self.enterContext(patch.object(os, "geteuid", return_value=0))
        self.enterContext(patch.object(os, "chown"))
        self.enterContext(patch.object(systemd, "INSTALLED_UNIT", self.unit))
        self.process = self.enterContext(patch.object(systemd, "process_matches", return_value=True))
        for name in ("PROFILE", "GCROOT", "AUTOSTART"):
            self.enterContext(patch.object(systemd, name, self.root / name))
        self.enterContext(patch.object(systemd, "PINNED_UNIT", self.pinned))
        for module in (self.cli, self.cli.subscriptions, systemd):
            self.enterContext(patch.object(module, "require_root_owned", self.owned))
        self.enterContext(patch.object(subprocess, "run", self.external))

    def owned(self, path, expected_type, *, missing_ok=False):
        self.assertTrue(path.is_relative_to(self.root))
        if missing_ok and not path.exists():
            return None
        info = path.lstat()
        self.assertTrue(expected_type(info.st_mode))
        return info

    def external(self, args, **options):
        self.calls.append(args)
        if args[0] == "curl":
            _, _, url = shlex.split(options["input"])
            Path(args[args.index("--output") + 1]).write_text(self.responses[url])
        elif args[0] in ("core", self.core):
            if Path(args[args.index("-f") + 1]).read_text().startswith("broken:"):
                return subprocess.CompletedProcess(args, 1, b"proxy group: private-value")
        elif "show" in args:
            state = "active" if self.pid else "inactive"
            return subprocess.CompletedProcess(args, 0, f"LoadState=loaded\nActiveState={state}\nMainPID={self.pid}\n"
                                              f"Id=mihomo.service\nFragmentPath={self.fragment}\n"
                                              f"DropInPaths={self.drop_ins}\nNeedDaemonReload=no")
        elif "is-enabled" in args:
            return subprocess.CompletedProcess(args, 1, "disabled")
        elif "restart" in args:
            self.restarts.append(self.config.read_bytes())
            if self.reject_restart:
                self.reject_restart = False
                self.pid = 0
                raise subprocess.CalledProcessError(1, args)
            self.pid += 1
        elif "enable" in args or "disable" in args:
            pass
        elif "reload" in args:
            if not self.pid:
                raise subprocess.CalledProcessError(1, args)
        elif "stop" in args:
            self.pid = 0
        else:
            self.fail(f"unexpected command: {args[0]}")
        return subprocess.CompletedProcess(args, 0, b"")

    def run_cli(self, *args, stdin=""):
        out = io.StringIO()
        stream = io.StringIO(stdin) if isinstance(stdin, str) else stdin
        with (
            patch.object(sys, "argv", ["mihomoctl", *args]),
            patch.object(sys, "stdin", stream),
            contextlib.redirect_stdout(out),
        ):
            self.returncode = self.cli.main()
        return out.getvalue()

    def test_public_status_never_opens_subscription_sources(self):
        legacy = self.root / "config-source"
        legacy.write_text("https://example.invalid/legacy\n")
        original_open = Path.open

        def public_open(path, *args, **kwargs):
            self.assertNotIn(path, (self.registry, legacy))
            return original_open(path, *args, **kwargs)

        for source in (legacy, self.registry):
            with self.subTest(source=source.name):
                if source == self.registry:
                    self.run_cli("subscription", "list", "--json")
                self.assertTrue(source.is_file())
                with patch.object(Path, "open", public_open):
                    state = json.loads(self.run_cli("status", "--json"))
                    self.assertIsNone(state["active_id"])
                    self.assertIsNone(state["source_set"])
                    self.assertIn("需授权查看", self.run_cli("status"))

    def test_migration_and_monotonic_selection(self):
        legacy = self.root / "config-source"
        legacy.write_text("https://example.invalid/legacy\n")
        self.assertIsNone(json.loads(self.run_cli("status", "--json"))["source_set"])
        self.assertTrue(legacy.exists())
        result = json.loads(self.run_cli("subscription", "list", "--json"))
        self.assertEqual(result, {"active_id": 1, "subscriptions": [{"id": 1, "name": "default"}]})
        self.assertFalse(legacy.exists())
        self.assertEqual(stat.S_IMODE(self.registry.stat().st_mode), 0o600)
        self.run_cli("subscription", "add", "备用", "--stdin", stdin="https://example.invalid/b")
        self.run_cli("subscription", "remove", "--id", "2")
        self.run_cli("subscription", "add", "1", "--stdin", stdin="https://example.invalid/c")
        self.assertFalse(any(command[0] == "curl" for command in self.calls))
        with self.assertRaises(ControlError):
            self.run_cli("subscription", "remove", "--id", "1")
        first = "rules: ['MATCH,DIRECT']\n"
        second = "rules: ['MATCH,REJECT']\n"
        self.responses.update({"https://example.invalid/legacy": first, "https://example.invalid/c": second})
        first_update = json.loads(self.run_cli("config", "update", "--json"))
        self.assertFalse(first_update["restarted"])
        self.assertEqual(self.config.read_text(), first)
        self.pid = 30
        selected = json.loads(self.run_cli("subscription", "use", "1", "--json"))
        self.assertEqual(selected["active_id"], 3)
        self.assertEqual(self.restarts, [second.encode()])
        self.assertNotIn("example.invalid", self.run_cli("subscription", "list", "--json"))
        self.assertEqual(self.config.read_text(), second)
        self.responses["https://example.invalid/c"] = "mode: direct\n" + second
        self.run_cli("config", "update")
        self.assertEqual(self.config.read_text(), "mode: direct\n" + second)

    def test_edit_keeps_identity_and_defers_download(self):
        old = "https://example.invalid/old"
        new = "https://example.invalid/rotated"
        self.responses[old] = "rules: ['MATCH,DIRECT']\n"
        self.responses[new] = "rules: ['MATCH,REJECT']\n"
        self.run_cli("subscription", "add", "daily", "--stdin", stdin=old)
        self.run_cli("subscription", "use", "daily")
        self.run_cli("subscription", "add", "spare", "--stdin", stdin=old)
        self.pid = 30
        self.calls.clear()
        self.run_cli("subscription", "edit", "spare", "--name", "backup")
        receipt = self.run_cli("subscription", "edit", "--id", "1", "--stdin", stdin=new)
        self.assertIn("更新当前配置", receipt)
        self.assertNotIn(new, receipt)
        self.assertEqual(json.loads(self.registry.read_bytes()), {
            "next_id": 3, "active_id": 1, "subscriptions": [
                {"id": 1, "name": "daily", "url": new}, {"id": 2, "name": "backup", "url": old}]})
        self.assertEqual(self.config.read_text(), self.responses[old])
        self.assertFalse(any(call[0] == "curl" for call in self.calls))
        self.assertEqual(self.restarts, [])
        self.run_cli("config", "update")
        self.assertEqual(self.restarts, [self.responses[new].encode()])

    def test_invalid_edits_preserve_both_fields(self):
        for name in ("one", "two"):
            self.run_cli("subscription", "add", name, "--stdin", stdin=f"https://example.invalid/{name}")
        before = self.registry.read_bytes()
        for name, url in (("two", "https://example.invalid/new"), ("new", "invalid"), ("new", "")):
            with self.subTest(name=name, url=url), self.assertRaises(ControlError):
                self.run_cli("subscription", "edit", "--id", "1", "--name", name, "--stdin", stdin=url)
            self.assertEqual(self.registry.read_bytes(), before)

    def test_port_validation_allows_repair_of_legacy_source(self):
        (self.root / "config-source").write_text("https://example.invalid:bad/old")
        listing = json.loads(self.run_cli("subscription", "list", "--json"))
        self.assertEqual(listing, {"active_id": 1, "subscriptions": [{"id": 1, "name": "default"}]})
        before = self.registry.read_bytes()
        for port in ("4433x", "65536", "0", ""):
            for command in (("add", "new"), ("edit", "--id", "1", "--name", "renamed")):
                with self.subTest(port=port, command=command), self.assertRaisesRegex(ControlError, "端口"):
                    self.run_cli("subscription", *command, "--stdin", stdin=f"https://example.invalid:{port}/new")
                self.assertEqual(self.registry.read_bytes(), before)
        url = "https://[::1]:65535/repaired"
        self.run_cli("subscription", "edit", "--id", "1", "--stdin", stdin=url)
        self.assertEqual(json.loads(self.registry.read_bytes())["subscriptions"],
                         [{"id": 1, "name": "default", "url": url}])
        self.assertFalse(any(call[0] == "curl" for call in self.calls))

    def test_failed_switch_preserves_active_and_runtime_config(self):
        for name in ("old", "new"):
            self.run_cli("subscription", "add", name, "--stdin", stdin=f"https://example.invalid/{name}")
        self.assertIsNone(json.loads(self.registry.read_text())["active_id"])
        self.responses["https://example.invalid/old"] = "rules: ['MATCH,DIRECT']\n"
        self.run_cli("subscription", "use", "--id", "1")
        old = self.config.read_bytes(), json.loads(self.registry.read_text())
        self.responses["https://example.invalid/new"] = "broken: true\nrules: ['MATCH,REJECT']\n"
        with self.assertRaisesRegex(ControlError, "策略组") as failure:
            self.run_cli("subscription", "use", "new")
        self.assertNotIn("private-value", str(failure.exception))
        new = "mode: direct\nrules: ['MATCH,REJECT']\n"
        self.responses["https://example.invalid/new"] = new
        self.pid = 40
        self.reject_restart = True
        with self.assertRaisesRegex(ControlError, "已保留原配置"):
            self.run_cli("subscription", "use", "--id", "2")
        self.assertEqual((self.config.read_bytes(), json.loads(self.registry.read_text())), old)
        self.assertEqual(self.restarts, [new.encode(), old[0]])

    def test_interrupt_after_selection_replace_restores_both_files(self):
        for name in ("first", "second"):
            self.run_cli("subscription", "add", name, "--stdin", stdin=f"https://example.invalid/{name}")
        self.responses.update({"https://example.invalid/first": "rules: ['MATCH,DIRECT']\n",
                               "https://example.invalid/second": "rules: ['MATCH,REJECT']\n"})
        self.run_cli("subscription", "use", "first")
        replace = os.replace

        def interrupted(source, target):
            replace(source, target)
            if target == self.registry and json.loads(target.read_bytes())["active_id"] == 2:
                raise KeyboardInterrupt

        with (
            patch.object(os, "replace", interrupted),
            contextlib.redirect_stderr(io.StringIO()),
            self.assertRaises(KeyboardInterrupt),
        ):
            self.run_cli("subscription", "use", "second")
        self.assertEqual(self.config.read_text(), self.responses["https://example.invalid/first"])
        self.assertEqual(json.loads(self.run_cli("subscription", "list", "--json"))["active_id"], 1)

    def test_conflicting_migration_does_not_block_stop(self):
        self.run_cli("subscription", "add", "old", "--stdin", stdin="https://example.invalid/old")
        legacy = self.root / "config-source"
        legacy.write_text("https://example.invalid/another")
        self.pid = 40
        self.run_cli("stop")
        self.assertEqual(self.pid, 0)
        with self.assertRaisesRegex(ControlError, "冲突"):
            self.run_cli("subscription", "list")

    def test_darwin_activation_protects_legacy_without_migration(self):
        legacy = self.root / "config-source"
        legacy.write_text("not a usable subscription")
        legacy.chmod(0o644)
        with patch.object(self.cli, "Backend", launchd.Backend):
            self.run_cli("--skip-boot-autostart")
        self.assertEqual(stat.S_IMODE(legacy.stat().st_mode), 0o600)
        self.assertFalse(self.registry.exists())

    def test_stop_refuses_foreign_or_unpinned_unit(self):
        self.pid = 40
        self.fragment = self.root / "vendor.service"
        with self.assertRaises(ControlError):
            self.run_cli("stop")
        self.fragment = self.unit
        self.unit.write_text("[Service]\nExecStart=/vendor/core\n")
        with self.assertRaises(ControlError):
            self.run_cli("stop")
        self.pinned.unlink()
        with self.assertRaises(ControlError):
            self.run_cli("stop")
        self.assertEqual(self.pid, 40)

    def test_controller_upgrade_uses_deployed_core(self):
        self.run_cli("subscription", "add", "daily", "--stdin", stdin="https://example.invalid/daily")
        self.responses["https://example.invalid/daily"] = "rules: ['MATCH,DIRECT']\n"
        self.run_cli("subscription", "use", "daily")
        self.assertEqual([call[0] for call in self.calls if "-t" in call], [self.core])

    def system_fixture(self):
        import switch
        self.enterContext(patch.object(switch, "require_root_owned", self.owned))
        self.enterContext(patch.object(switch, "STATE_FILE", self.root / "state"))
        self.enterContext(patch.object(switch, "BACKUP", self.root / "backup"))
        self.enterContext(patch.object(switch, "MANAGED_FILES", {str(self.unit)}))
        self.enterContext(patch.object(switch, "INSTALLED_UNIT", self.unit))
        for name in ("PROFILE", "GCROOT", "AUTOSTART"):
            self.enterContext(patch.object(switch, name, getattr(systemd, name)))
        target = self.root / "target"
        (target / "services").mkdir(parents=True)
        unit = target / "mihomo.service"
        unit.write_text("[Unit]\nX-HomeManager-Mihomo=1\n" + self.pinned.read_text())
        self.enterContext(patch.object(switch, "profile_files", lambda profile: {
            str(self.unit): profile.resolve() / "mihomo.service",
        }))
        self.enterContext(patch.object(switch, "check_host"))
        services = {"mihomo.service": {"storePath": str(unit)}, "sysinit-reactivation.target": {},
                    "system-manager.target": {}}
        (target / "services/services.json").write_text(json.dumps(services))

        def manager(args, **options):
            if args[0] == "systemctl" and "daemon-reload" in args:
                return subprocess.CompletedProcess(args, 0)
            if not isinstance(args[0], Path):
                return self.external(args, **options)
            self.calls.append(args)
            profile = args[0].parent.parent
            if args[0].name == "register-profile":
                for path in (systemd.PROFILE, systemd.GCROOT):
                    path.unlink(missing_ok=True)
                    path.symlink_to(profile)
            elif args[0].name == "activate":
                data = json.loads((profile / "services/services.json").read_bytes())
                self.unit.unlink(missing_ok=True)
                self.unit.symlink_to(data["mihomo.service"]["storePath"])
                switch.STATE_FILE.write_text(json.dumps({
                    "fileTree": {"files": [str(self.unit)], "backedUpFiles": []}, "services": data,
                }))
            elif args[0].name == "system-manager-engine" and args[1] == "deactivate":
                if self.unit.exists():
                    self.unit.unlink()
                    switch.STATE_FILE.unlink()
            else:
                self.fail(f"unexpected command: {args}")
            return subprocess.CompletedProcess(args, 0)

        self.enterContext(patch.object(subprocess, "run", manager))
        return target

    def test_migration_preserves_stopped_state_and_skips_second_sudo(self):
        target = self.system_fixture()
        self.run_cli("--switch-system")
        self.assertEqual(self.unit.resolve(), target / "mihomo.service")
        self.assertEqual(self.restarts, [])
        self.run_cli("enable")
        self.assertTrue(systemd.AUTOSTART.is_symlink())
        self.run_cli("disable")
        self.assertFalse(systemd.AUTOSTART.exists())
        self.assertTrue(self.unit.is_symlink())
        with patch.object(os, "geteuid", return_value=1000):
            self.assertIn("已是当前版本", self.run_cli("--switch-system"))

    def test_failed_migration_restores_running_unit_then_retries(self):
        self.system_fixture()
        self.pid = 30
        self.reject_restart = True
        with patch.object(self.cli.time, "monotonic", side_effect=range(100)), patch.object(self.cli.time, "sleep"):
            with self.assertRaisesRegex(ControlError, "已恢复"):
                self.run_cli("--switch-system")
            self.assertFalse(self.unit.is_symlink())
            self.assertEqual(self.unit.read_bytes(), self.pinned.read_bytes())
            self.assertTrue(self.pid)
            self.run_cli("--switch-system")
        self.assertTrue(self.unit.is_symlink())
        self.assertEqual(len(self.restarts), 3)

    def test_switch_refuses_foreign_service_before_register(self):
        self.system_fixture()
        self.unit.write_text("foreign")
        with self.assertRaises(ControlError):
            self.run_cli("--switch-system")
        self.assertFalse(systemd.PROFILE.exists())

    def test_recovery_preserves_manual_stop_after_activation(self):
        self.system_fixture()
        import switch
        self.pid = 30
        reconcile = switch.reconcile

        def interrupted(*args, **kwargs):
            reconcile(*args, **kwargs)
            raise SystemExit(1)

        with patch.object(self.cli.time, "monotonic", side_effect=range(100)), patch.object(self.cli.time, "sleep"):
            with patch.object(switch, "reconcile", interrupted), self.assertRaises(SystemExit):
                self.run_cli("--switch-system")
            self.run_cli("stop")
            self.assertEqual(self.pid, 0)
            self.run_cli("--switch-system")
        self.assertEqual(self.pid, 0)
        self.assertEqual(len(self.restarts), 1)
        self.assertFalse((self.root / ".system-switch").exists())

    def test_recovery_rejects_foreign_backup_before_deactivation(self):
        target = self.system_fixture()
        import switch
        self.pid = 30
        with patch.object(switch, "reconcile", side_effect=SystemExit), self.assertRaises(SystemExit):
            self.run_cli("--switch-system")
        switch.BACKUP.write_text("foreign")
        self.calls.clear()
        with self.assertRaisesRegex(ControlError, "固定"):
            self.run_cli("--switch-system")
        self.assertFalse([args for args in self.calls if isinstance(args[0], Path)])
        self.assertEqual(self.unit.resolve(), target / "mihomo.service")
        self.assertEqual(switch.BACKUP.read_text(), "foreign")
        self.assertTrue((self.root / ".system-switch").exists())

    def test_recovery_checks_loaded_unit_before_deactivation(self):
        target = self.system_fixture()
        import switch
        with patch.object(switch, "reconcile", side_effect=SystemExit), self.assertRaises(SystemExit):
            self.run_cli("--switch-system")
        self.calls.clear()
        for fragment, drop_ins in ((self.unit, "/etc/systemd/system/mihomo.service.d/custom.conf"),
                                   ("/usr/lib/systemd/system/mihomo.service", "")):
            self.fragment, self.drop_ins = fragment, drop_ins
            with self.subTest(fragment=fragment), self.assertRaises(ControlError):
                self.run_cli("--switch-system")
            self.assertFalse([args for args in self.calls if isinstance(args[0], Path)])
            self.assertEqual(self.unit.resolve(), target / "mihomo.service")
            self.assertTrue(switch.BACKUP.exists())
            self.assertTrue((self.root / ".system-switch").exists())

        self.fragment = self.unit
        self.run_cli("--switch-system")
        self.assertFalse((self.root / ".system-switch").exists())

    def test_retry_finishes_interrupted_migration_cleanup(self):
        self.system_fixture()
        import switch
        unlink = Path.unlink

        def interrupt_cleanup(path, *args, **kwargs):
            if path == switch.BACKUP:
                raise SystemExit
            return unlink(path, *args, **kwargs)

        with patch.object(Path, "unlink", interrupt_cleanup), self.assertRaises(SystemExit):
            self.run_cli("--switch-system")
        self.assertTrue((self.root / ".system-switch").exists())
        self.calls.clear()
        self.run_cli("--switch-system")
        self.assertFalse([args for args in self.calls if isinstance(args[0], Path)])
        self.assertFalse(switch.BACKUP.exists())
        self.assertFalse((self.root / ".system-switch").exists())

    def test_migration_cleanup_after_boot_restores_running_without_backup(self):
        self.system_fixture()
        import switch
        self.pid = 30
        pending = self.root / ".system-switch"
        unlink = Path.unlink

        def interrupt_cleanup(path, *args, **kwargs):
            if path == pending:
                raise SystemExit
            return unlink(path, *args, **kwargs)

        with patch.object(self.cli.time, "monotonic", side_effect=range(100)), patch.object(self.cli.time, "sleep"):
            with patch.object(Path, "unlink", interrupt_cleanup), self.assertRaises(SystemExit):
                self.run_cli("--switch-system")
            self.assertFalse(switch.BACKUP.exists())
            self.assertTrue(pending.exists())
            self.pid = 0
            self.calls.clear()
            self.run_cli("--switch-system")
        self.assertTrue(self.pid)
        self.assertFalse([args for args in self.calls if isinstance(args[0], Path)])
        self.assertFalse(pending.exists())

    def test_pending_switch_blocks_conflicting_changes(self):
        self.system_fixture()
        import switch
        with patch.object(switch, "reconcile", side_effect=SystemExit), self.assertRaises(SystemExit):
            self.run_cli("--switch-system")
        legacy = self.root / "config-source"
        legacy.write_text("https://example.invalid/legacy")
        for command in (("enable",), ("disable",), ("start",), ("restart",), ("config", "update"),
                        ("subscription", "use", "daily"), ("subscription", "list")):
            with self.subTest(command=command), self.assertRaisesRegex(ControlError, "hms"):
                self.run_cli(*command)
        self.assertTrue(legacy.exists())
        self.assertFalse(self.registry.exists())
        self.assertFalse(systemd.AUTOSTART.is_symlink())
        self.assertIn("服务", self.run_cli("status"))

    def test_recovery_preserves_stop_across_boot_without_original_pid(self):
        self.system_fixture()
        import switch
        with patch.object(systemd.Backend, "autostart_enabled", return_value=True):
            with patch.object(switch, "reconcile", side_effect=SystemExit), self.assertRaises(SystemExit):
                self.run_cli("--switch-system")
            self.run_cli("stop")
            self.pid = 30  # Started at boot while the switch was pending.
            self.run_cli("--switch-system")
        self.assertEqual(self.pid, 0)
        self.assertFalse((self.root / ".system-switch").exists())

    def test_retry_reloads_restored_legacy_unit_after_reload_failure(self):
        self.system_fixture()
        import switch
        with (patch.object(switch, "reconcile", side_effect=ControlError("activation failed")),
              patch.object(systemd.Backend, "daemon_reload", side_effect=ControlError("reload failed")),
              self.assertRaisesRegex(ControlError, "恢复均未完成")):
            self.run_cli("--switch-system")
        self.assertFalse(switch.BACKUP.exists())
        self.assertEqual(self.unit.read_bytes(), self.pinned.read_bytes())
        manager = subprocess.run
        reloads = []

        def stale_until_reload(args, **kwargs):
            if "daemon-reload" in args:
                reloads.append(args)
            if "show" in args and not reloads:
                return subprocess.CompletedProcess(args, 0, "Id=mihomo.service\nLoadState=not-found\n"
                                                           "FragmentPath=\nDropInPaths=\nNeedDaemonReload=no")
            return manager(args, **kwargs)

        with patch.object(subprocess, "run", stale_until_reload):
            self.unit.write_text("foreign")
            with self.assertRaises(ControlError):
                self.run_cli("--switch-system")
            self.assertFalse(reloads)
            shutil.copyfile(self.pinned, self.unit)
            self.run_cli("--switch-system")
        self.assertTrue(reloads)
        self.assertTrue(self.unit.is_symlink())
        self.assertFalse((self.root / ".system-switch").exists())

    def test_register_failure_keeps_original_process(self):
        self.system_fixture()
        self.pid = 30
        manager = subprocess.run

        def reject_registration(args, **kwargs):
            if Path(args[0]).name == "register-profile":
                raise subprocess.CalledProcessError(1, args)
            return manager(args, **kwargs)

        with (patch.object(subprocess, "run", reject_registration),
              patch.object(self.cli.time, "monotonic", side_effect=range(100)), patch.object(self.cli.time, "sleep"),
              self.assertRaisesRegex(ControlError, "已恢复")):
            self.run_cli("--switch-system")
        self.assertEqual(self.restarts, [])
        self.assertEqual(self.pid, 30)
        self.assertEqual(self.unit.read_bytes(), self.pinned.read_bytes())
        self.assertFalse((self.root / ".system-switch").exists())

    def managed_upgrade(self):
        target = self.system_fixture()
        self.run_cli("--switch-system")
        new = self.root / "new"
        shutil.copytree(target, new)
        manifest = new / "services/services.json"
        services = json.loads(manifest.read_bytes())
        services["mihomo.service"]["storePath"] = str(new / "mihomo.service")
        manifest.write_text(json.dumps(services))
        self.cli.SETTINGS["systemProfile"] = str(new)
        self.calls.clear()
        self.pid = 30
        self.enterContext(patch.object(self.cli.time, "monotonic", side_effect=range(200)))
        self.enterContext(patch.object(self.cli.time, "sleep"))
        return target, new

    def test_persistent_registration_failure_keeps_managed_service_usable(self):
        previous, new = self.managed_upgrade()
        manager = subprocess.run
        attempts = []

        def denied(args, **kwargs):
            if Path(args[0]).name == "register-profile":
                attempts.append(args[0])
                raise subprocess.CalledProcessError(1, args)
            return manager(args, **kwargs)

        with patch.object(subprocess, "run", denied):
            with self.assertRaisesRegex(ControlError, "已恢复"):
                self.run_cli("--switch-system")
            self.run_cli("subscription", "list")
        self.assertEqual(attempts, [new / "bin/register-profile"])
        self.assertEqual(systemd.PROFILE.resolve(), previous)
        self.assertEqual(self.pid, 30)
        self.assertFalse((self.root / ".system-switch").exists())

    def test_resume_verified_target_without_rollback_or_restart(self):
        _, new = self.managed_upgrade()
        import switch
        reconcile = switch.reconcile

        def interrupted(*args, **kwargs):
            reconcile(*args, **kwargs)
            raise SystemExit(1)

        with patch.object(switch, "reconcile", interrupted), self.assertRaises(SystemExit):
            self.run_cli("--switch-system")
        active_pid = self.pid
        self.calls.clear()
        self.run_cli("--switch-system")
        self.assertFalse([args for args in self.calls if isinstance(args[0], Path)])
        self.assertEqual(self.pid, active_pid)
        self.assertEqual(self.unit.resolve(), new / "mihomo.service")
        self.assertFalse((self.root / ".system-switch").exists())

    def test_resume_same_core_but_changed_unit_requires_new_process(self):
        _, new = self.managed_upgrade()
        import switch
        activate = switch.activate

        def old_unit_restarted(profile):
            self.pid += 1
            activate(profile)

        with (patch.object(switch, "activate", old_unit_restarted),
              patch.object(switch, "reconcile", side_effect=SystemExit), self.assertRaises(SystemExit)):
            self.run_cli("--switch-system")
        self.assertEqual(self.pid, 31)
        self.run_cli("--switch-system")
        self.assertNotEqual(self.pid, 31)
        self.assertEqual(self.unit.resolve(), new / "mihomo.service")

    def test_retry_does_not_accept_failed_activation_while_rollback_is_blocked(self):
        previous, new = self.managed_upgrade()
        self.pid = 0
        manager = subprocess.run

        def failed_switch(args, **kwargs):
            if args[0] == previous / "bin/register-profile":
                raise subprocess.CalledProcessError(1, args)
            result = manager(args, **kwargs)
            if args[0] == new / "bin/activate":
                raise subprocess.CalledProcessError(1, args)
            return result

        with patch.object(subprocess, "run", failed_switch):
            with self.assertRaisesRegex(ControlError, "恢复均未完成"):
                self.run_cli("--switch-system")
            with self.assertRaises(subprocess.CalledProcessError):
                self.run_cli("--switch-system")
        self.assertTrue((self.root / ".system-switch").exists())
        self.run_cli("--switch-system")
        self.assertFalse((self.root / ".system-switch").exists())
        self.assertEqual(self.pid, 0)

    def test_explicit_activation_failure_restores_previous_generation(self):
        previous, _ = self.managed_upgrade()
        manager = subprocess.run

        def fail_after_writing(args, **kwargs):
            result = manager(args, **kwargs)
            if args[0] == self.root / "new/bin/activate":
                raise subprocess.CalledProcessError(1, args)
            return result

        with patch.object(subprocess, "run", fail_after_writing), self.assertRaisesRegex(ControlError, "已恢复"):
            self.run_cli("--switch-system")
        self.assertEqual(systemd.PROFILE.resolve(), previous)
        self.assertEqual(self.unit.resolve(), previous / "mihomo.service")
        self.assertEqual(self.pid, 30)
        self.assertFalse((self.root / ".system-switch").exists())

    def test_legacy_autostart_success_and_foreign_dependencies(self):
        self.run_cli("enable")
        self.assertIsNone(self.returncode)
        self.run_cli("disable")
        self.assertIsNone(self.returncode)
        with (patch.object(systemd.Backend, "run", return_value=subprocess.CompletedProcess(
                [], 0, "WantedBy=other.target")) as call, self.assertRaises(ControlError)):
            systemd.Backend(self.cli.SETTINGS).disable()
        self.assertEqual(call.call_count, 1)

    def test_external_manager_service_is_not_ours(self):
        target = self.system_fixture()
        self.run_cli("--switch-system")
        (target / "mihomo.service").write_bytes(self.pinned.read_bytes())
        with self.assertRaises(ControlError):
            self.run_cli("stop")
        self.assertFalse(any("stop" in call for call in self.calls))

    def test_interrupted_activation_before_state_write(self):
        target = self.system_fixture()
        import switch
        original = switch.activate

        def crash(profile):
            original(profile)
            switch.STATE_FILE.unlink()
            raise SystemExit(1)

        with patch.object(switch, "activate", crash), self.assertRaises(SystemExit):
            self.run_cli("--switch-system")
        self.assertTrue(self.unit.is_symlink())
        systemd.PROFILE.unlink()
        systemd.PROFILE.symlink_to(self.root / "foreign")
        with self.assertRaisesRegex(ControlError, "其他系统部署"):
            self.run_cli("--switch-system")
        self.assertEqual(systemd.PROFILE.readlink(), self.root / "foreign")
        systemd.PROFILE.unlink()
        systemd.PROFILE.symlink_to(target)
        self.run_cli("--switch-system")
        self.assertFalse((self.root / ".system-switch").exists())
        self.assertEqual(self.unit.resolve(), target / "mihomo.service")

    def test_first_activation_file_tree_without_services_is_recoverable(self):
        self.system_fixture()
        import switch
        original = switch.activate

        def failed_bus(profile):
            original(profile)
            state = json.loads(switch.STATE_FILE.read_bytes())
            state["services"] = {}
            switch.STATE_FILE.write_text(json.dumps(state))
            raise ControlError("D-Bus")

        with patch.object(switch, "activate", failed_bus), self.assertRaisesRegex(ControlError, "已恢复"):
            self.run_cli("--switch-system")
        self.assertFalse(self.unit.is_symlink())
        self.assertFalse((self.root / ".system-switch").exists())
        self.run_cli("--switch-system")
        self.assertTrue(self.unit.is_symlink())

    def test_fast_path_checks_record_and_disable_checks_remaining_dependencies(self):
        self.system_fixture()
        import switch
        self.run_cli("--switch-system")
        self.run_cli("enable")
        with (patch.object(systemd.Backend, "run", return_value=subprocess.CompletedProcess(
                [], 0, "WantedBy=multi-user.target")) as query, self.assertRaises(ControlError)):
            systemd.Backend(self.cli.SETTINGS).disable()
        self.assertEqual(query.call_count, 2)
        switch.STATE_FILE.unlink()
        with patch.object(os, "geteuid", return_value=1000), self.assertRaisesRegex(ControlError, "缺少"):
            self.run_cli("--switch-system")

    def test_retry_after_deactivation_removed_link_before_saving_state(self):
        self.system_fixture()
        import switch
        original = switch.activate
        manager = subprocess.run

        def crash(profile):
            original(profile)
            state = json.loads(switch.STATE_FILE.read_bytes())
            state["services"] = {}
            switch.STATE_FILE.write_text(json.dumps(state))
            raise ControlError("D-Bus")

        def interrupted(args, **kwargs):
            if args[-1] == "deactivate":
                self.unit.unlink()
                raise SystemExit(1)
            return manager(args, **kwargs)

        with (patch.object(switch, "activate", crash), patch.object(subprocess, "run", interrupted),
              self.assertRaises(SystemExit)):
            self.run_cli("--switch-system")
        self.assertFalse(self.unit.exists())
        self.assertTrue(switch.STATE_FILE.exists())
        self.run_cli("--switch-system")
        self.assertTrue(self.unit.is_symlink())
        self.assertFalse((self.root / ".system-switch").exists())

    def test_switch_noninteractive_sudo_denied(self):
        with (patch.object(os, "geteuid", return_value=1000), patch.dict(os.environ, HMOPS_NONINTERACTIVE="1"),
              patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 1)) as call,
              contextlib.redirect_stderr(io.StringIO())):
            self.run_cli("--switch-system")
        self.assertIn("-n", call.call_args.args[0])
        self.assertEqual(self.returncode, 77)

    def test_kernel_change_during_validation_aborts_application(self):
        (self.root / "config-source").write_text("https://example.invalid/test")
        self.responses["https://example.invalid/test"] = "rules: ['MATCH,DIRECT']\n"
        self.pid = 30
        self.process.side_effect = [True, True, False]
        with self.assertRaisesRegex(ControlError, "与已部署服务不一致"):
            self.run_cli("config", "update")
        self.assertEqual(self.config.read_bytes(), b"")

    def test_generation_timestamp_does_not_restart(self):
        (self.root / "config-source").write_text("https://example.invalid/test")
        url = "https://example.invalid/test"
        self.responses[url] = "# generated\n# 生成时间：2026-11-28T08:00:00+08:00\nrules: ['MATCH,DIRECT']\n"
        self.run_cli("config", "update")
        self.pid = 30
        self.responses[url] = self.responses[url].replace("T08:", "T09:")
        result = json.loads(self.run_cli("config", "update", "--json"))
        self.assertFalse(result["changed"])
        self.assertFalse(result["restarted"])
        self.assertEqual(self.pid, 30)

    def test_darwin_log_limit_spans_current_file_and_archive(self):
        (self.root / "mihomo.log").write_text("current\n")
        with gzip.open(self.root / "mihomo.log.1.gz", "wb") as stream:
            stream.write(b"older\nprevious\n")
        with patch.object(sys, "platform", "darwin"):
            result = self.run_cli("logs", "-n", "2")
        self.assertEqual(result.splitlines(), ["previous", "current"])

    def test_reload_requires_sudo_and_does_not_apply_subscriptions(self):
        with (
            patch.object(os, "geteuid", return_value=501),
            patch.object(os, "execv", side_effect=PermissionError) as sudo,
            self.assertRaises(PermissionError),
        ):
            self.run_cli("--non-interactive", "reload")
        binary, args = sudo.call_args.args
        self.assertEqual((binary, args[:3], args[-1]), ("/fixture/sudo", ["sudo", "-n", "--"], "reload"))
        self.pid = 40
        result = self.run_cli("reload")
        self.assertIn("SIGHUP", result)
        self.assertTrue(any("reload" in command for command in self.calls))
        self.assertFalse(self.registry.exists())

    def test_tui_authorization_on_piped_stdio(self):
        for mode, flags in (("cached", ["-n"]), ("terminal", [])):
            with (
                patch.object(os, "geteuid", return_value=501),
                patch.object(os, "execv", side_effect=PermissionError) as sudo,
                self.assertRaises(PermissionError),
            ):
                self.run_cli("--hmops-auth", mode, "subscription", "list", "--json")
            self.assertEqual(sudo.call_args.args, ("/fixture/sudo", [
                "sudo", *flags, "--", "/fixture/python", "-I", str(self.root.resolve()),
                "--hmops-auth", mode, "subscription", "list", "--json",
            ]))
        self.addCleanup(signal.signal, signal.SIGUSR1, signal.getsignal(signal.SIGUSR1))
        with open(os.devnull) as closed, self.assertRaises(self.cli.OperationInterrupted):
            self.run_cli("--hmops-auth", "cached", "stop", stdin=closed)
        self.assertFalse(any("stop" in args for args in self.calls))
        with tempfile.TemporaryFile() as stream:
            stream.write(b"G")
            stream.seek(0)
            ack, data = self.run_cli("--hmops-auth", "cached", "subscription", "list", "--json", stdin=stream).split("\n", 1)
        self.assertEqual(ack, "HMOPS-AUTHORIZED")
        self.assertEqual(json.loads(data)["subscriptions"], [])

    def test_cancel_while_waiting_for_controller_lock(self):
        self.addCleanup(signal.signal, signal.SIGUSR1, signal.getsignal(signal.SIGUSR1))
        read_input, write_input = os.pipe()
        with (os.fdopen(read_input) as request, os.fdopen(write_input, "wb") as control,
              (self.root / ".ctl.lock").open("a") as held):
            flock = fcntl.flock
            flock(held, fcntl.LOCK_EX)

            def contend(lock, operation):
                control.write(b"\x03")
                control.flush()
                return flock(lock, operation)

            # 若控制器忽略中断请求，超时后释放锁，避免测试一直等待。
            timeout = threading.Timer(3, flock, args=(held, fcntl.LOCK_UN))
            timeout.start()
            try:
                control.write(b"G")
                control.flush()
                with (patch.object(fcntl, "flock", contend),
                      self.assertRaises(self.cli.OperationInterrupted)):
                    self.run_cli("--hmops-auth", "cached", "stop", stdin=request)
            finally:
                timeout.cancel()
                timeout.join()
        self.assertFalse(any("stop" in args for args in self.calls))

    def test_live_logs_use_authenticated_local_stream(self):
        requests = []

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                requests.append((self.path, self.headers.get("Authorization")))
                self.send_response(200)
                self.end_headers()
                self.wfile.write(b'{"type":"warning","payload":"fixture message"}\n')

            def log_message(self, format: str, *args: object) -> None:
                pass

        with HTTPServer(("127.0.0.1", 0), Handler) as server:
            server.timeout = 2
            self.config.write_text(f"external-controller: 127.0.0.1:{server.server_port}\nsecret: fixture\n")
            worker = threading.Thread(target=server.handle_request, daemon=True)
            worker.start()
            out = io.StringIO()
            with (
                contextlib.redirect_stdout(out),
                patch.object(sys, "argv", ["mihomoctl", "logs", "--live", "--level", "warning"]),
                self.assertRaisesRegex(ControlError, "已断开"),
            ):
                self.cli.main()
            worker.join(3)
        self.assertEqual(requests, [("/logs?level=warning", "Bearer fixture")])
        self.assertEqual(out.getvalue(), "[warning] fixture message\n")

    def test_status_distinguishes_uninstalled_failed_and_unknown(self):
        for properties, expected in (
            ("LoadState=not-found", "not-installed"),
            ("LoadState=loaded\nActiveState=failed\nMainPID=0", "failed"),
            ("", "unknown"),
        ):
            with self.subTest(expected=expected), patch.object(subprocess, "run", return_value=
                    subprocess.CompletedProcess([], 0, properties)):
                self.assertEqual(json.loads(self.run_cli("status", "--json"))["state"], expected)
