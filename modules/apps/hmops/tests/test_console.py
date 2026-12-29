import json
import os
import shlex
import signal
import subprocess
import sys
import tempfile
import time
import unicodedata
import unittest
from pathlib import Path

BINARY = Path(os.environ.get("HMOPS_TEST_BIN", Path(__file__).resolve().parents[1] / "target/debug/hmops")).resolve()
CONTROLLER = """#!/bin/sh
if test "$1" = --hmops-auth; then
    mode=$2; shift 2
    if test -e "$HOME/require-auth"; then
        if test "$mode" = cached; then echo 'sudo: a password is required' >&2; exit 1; fi
        printf 'fixture-auth> ' > /dev/tty
        IFS= read -r reply < /dev/tty && test "$reply" = 'fixture-pass' || exit 1
        rm "$HOME/require-auth"
    fi
    case " $* " in *' --stdin '*) IFS= read -r url || exit 2;; esac
    while test -e "$HOME/hold-auth"; do sleep .03; done
    echo HMOPS-AUTHORIZED
    test "$(dd bs=1 count=1 2>/dev/null)" = G || exit 130
fi
case "$*" in
  'status --json')
    echo read >> "$HOME/status-calls"
    while test -e "$HOME/hold-status"; do sleep 0.03; done
    cat "$HOME/status";;
  'subscription list --json')
    while test -e "$HOME/hold-subscriptions"; do sleep .03; done
    cat "$HOME/subscriptions";;
  'subscription add --stdin -- sample')
    test "$url" = 'https://example.invalid/fixture-only' || exit 2
    touch "$HOME/added";;
  'subscription edit --id 43 --name=source2')
    echo '{"active_id":43,"subscriptions":[{"id":43,"name":"source2"}]}' > "$HOME/subscriptions"
    echo '已保存订阅 #43。';;
  'subscription edit --id 43 --stdin')
    test "$url" = 'https://example.invalid/rotated' || exit 2
    echo '已保存订阅 #43。执行「更新当前配置」后应用新地址。';;
  'subscription remove --id 43')
    echo 'mihomoctl: 未找到指定订阅' >&2; exit 1;;
  'subscription use --id 43 --json')
    cat "$HOME/use-receipt";;
  'stop')
    echo stop >> "$HOME/applied"
    echo '{"state":"stopped","autostart":true}' > "$HOME/status";;
  'config update --json')
    echo update >> "$HOME/applied"
    if test -e "$HOME/wait-interrupt"; then
        echo $$ > "$HOME/controller-pid"
        test "$(dd bs=1 count=1 2>/dev/null)" = "$(printf '\\003')" || exit 2
        exit 130
    fi
    while test -e "$HOME/hold-update"; do sleep .03; done
    echo '{"message":"配置已更新"}';;
  'restart')
    echo restart >> "$HOME/applied"
    echo 'sudo: a password is required' >&2; exit 1;;
  'logs -n 100 -f')
    exec 3<> "$HOME/release"
    echo $$ >> "$HOME/follows"
    if test -f "$HOME/history"; then cat "$HOME/history"; fi
    echo record-A
    read -r release <&3 && echo record-B;;
  *) echo "$*" >> "$HOME/unexpected"; exit 2;;
esac
"""


class ConsoleTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.socket = ["tmux", "-S", str(self.root / "tmux"), "-f", "/dev/null"]
        self.addCleanup(subprocess.run, [*self.socket, "kill-server"], stderr=subprocess.DEVNULL)
        config = self.root / "hmops"
        config.mkdir()
        self.manifest = config / "host.json"
        self.set_modules(["mihomo"])
        self.set_status("unknown")
        controller = self.root / "mihomoctl"
        controller.write_text(CONTROLLER)
        controller.chmod(0o700)
        (self.root / "journalctl").symlink_to(controller)
        os.mkfifo(self.root / "release")
        self.follows = self.root / "follows"

    def tearDown(self):
        self.assertFalse((self.root / "unexpected").exists(), "unexpected controller command")

    def set_status(self, state):
        (self.root / "status").write_text(json.dumps({"state": state, "autostart": True}))

    def set_modules(self, modules):
        self.manifest.write_text(json.dumps({
            "name": "fixture", "system": "x86_64-linux", "modules": ["apps/" + name for name in modules]
        }))

    def tmux(self, *args):
        return subprocess.check_output([*self.socket, *args], text=True)

    def start(self, width, height, motion="off"):
        command = ["env", f"HOME={self.root}", f"XDG_CONFIG_HOME={self.root}",
                   f"PATH={self.root}:{os.environ['PATH']}", str(BINARY), "tui", "--motion", motion]
        self.tmux("new-session", "-d", "-s", "fixture", "-x", str(width), "-y", str(height),
                  "exec " + shlex.join(command))
        self.see("配置状态")

    def keys(self, *keys):
        self.tmux("send-keys", "-t", "fixture", *keys)

    def wheel(self, x, y, direction, count=1):
        button = {"up": 64, "down": 65}[direction]
        self.tmux("send-keys", "-t", "fixture", "-l", f"\x1b[<{button};{x};{y}M" * count)

    def position(self, label, last=False) -> tuple[int, int]:
        frame = self.see(label)
        rows = list(enumerate(frame.splitlines(), 1))
        for y, line in reversed(rows) if last else rows:
            if label in line:
                x = 1 + sum(2 if unicodedata.east_asian_width(ch) in ("F", "W") else 1
                            for ch in line[:line.index(label)])
                return x, y
        self.fail(f"Could not locate {label!r} on a single line")

    def click(self, label, last=False):
        x, y = self.position(label, last)
        self.tmux("send-keys", "-t", "fixture", "-l", f"\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m")

    def see(self, *texts, target="fixture"):
        deadline = time.monotonic() + 5
        while True:
            frame = self.tmux("capture-pane", "-pt", target)
            if all(text in frame for text in texts):
                return frame
            if time.monotonic() > deadline:
                self.fail(f"missing {texts} in:\n{frame}")
            time.sleep(.03)

    def services(self):
        self.keys("Right", "Right", "Enter")
        self.see("➤ Mihomo")
        self.keys("Enter")
        return self.see("服务 / Mihomo", "需授权查看")

    def search(self, label, expected):
        self.keys("/", label)
        self.see(expected)
        self.keys("Escape")

    def test_return_to_selected_service_from_detail(self):
        self.set_modules(["mihomo", "multica"])
        self.start(104, 24)
        self.keys("Right", "Right", "Enter", "Down")
        self.see("➤ Multica")
        self.keys("Enter")
        self.see("Multica / 服务管理")
        self.keys("Escape")
        self.see("➤ Multica")

        for module, title in (("Multica", "Multica / 服务管理"), ("Mihomo", "服务 / Mihomo")):
            with self.subTest(search=module):
                self.keys("/", f"管理 {module}")
                self.see(f"{module} · 管理 {module}")
                self.keys("Enter")
                self.see(title)
                self.keys("Escape")
                self.see("➤ Multica")

    def test_user_service_controls_refresh_in_place(self):
        self.set_modules(["mihomo", "multica", "magpie"])
        ctl = self.root / "systemctl"
        ctl.write_text("""#!/bin/sh
test "$1" = --user || exit 2
case "$2" in
  show)
    echo LoadState=loaded
    if test -f "$HOME/$4"; then echo ActiveState=active; echo SubState=running
    else echo ActiveState=inactive; fi;;
  start|restart) echo "$2" > "$HOME/$3";;
  stop) rm -f "$HOME/$3";;
  *) exit 2;;
esac
""")
        ctl.chmod(0o700)
        (self.root / "hold-status").touch()
        self.start(80, 24)
        self.click("服务")
        self.see("➤ Mihomo", "正在刷新服务状态", "已停止")
        for module, unit in (("Multica", "multica-daemon.service"), ("Magpie", "magpie.service")):
            self.keys("/", f"管理 {module}", "Enter")
            self.see(f"{module} / 服务管理", "已停止")
            self.click("启动服务")
            self.keys("Escape")
            self.see("➤ 启动服务")
            self.assertFalse((self.root / unit).exists())
            for action, status in (("启动服务", "运行中"), ("停止服务", "已停止"), ("重启服务", "运行中")):
                self.click(action)
                self.click(f"[ {action} ]")
                self.see(f"{action} · 已完成", f"服务状态  {status}", f"➤ {action}")
            self.assertEqual((self.root / unit).read_text().strip(), "restart")
        self.click("总览")
        (self.root / "magpie.service").unlink()
        self.keys("/", "管理 Magpie", "Enter")
        self.see("Magpie / 服务管理", "服务状态  已停止")

    def test_service_snapshot_preserves_selected_search_action(self):
        self.set_modules(["mihomo", "multica", "magpie"])
        hold = self.root / "hold-status"
        hold.touch()
        self.set_status("stopped")
        self.start(80, 24)
        self.click("服务")
        self.keys("/", "启动服务", "Down")
        self.see("➤ 服务  /  Magpie · 启动服务")
        hold.unlink()
        self.see("Mihomo · 启动服务", "➤ 服务  /  Magpie · 启动服务")
        self.keys("Enter")
        self.see("Magpie / 启动服务")

    def test_service_status_refresh_keeps_cache_and_focus(self):
        self.set_modules(["magpie"])
        ctl = self.root / "systemctl"
        ctl.write_text("""#!/bin/sh
case "$2" in
  start) exit 0;;
  show) read -r state < "$HOME/release"; test "$state" != error || exit 1;;
  *) exit 2;;
esac
echo LoadState=loaded
if test "$state" = running; then echo ActiveState=active; echo SubState=running
else echo ActiveState=inactive; echo SubState=dead; fi
""")
        ctl.chmod(0o700)
        release = os.open(self.root / "release", os.O_RDWR)
        self.addCleanup(os.close, release)
        self.start(80, 24)
        self.keys("/", "查询服务状态", "Enter")
        self.see("读取中", "➤ 查询服务状态")
        self.keys("Enter", "Enter", "Up")
        frame = self.see("➤ 查看服务日志", "检查网关健康", "查询服务状态")
        self.assertNotIn("查看管理页入口", frame)
        os.write(release, b"dead\n")
        self.see("SubState=dead", "➤ 查看服务日志")
        self.click("查询服务状态")
        self.see("已停止 · 刷新中", "SubState=dead")
        self.click("启动服务")
        self.click("[ 启动服务 ]")
        self.see("启动服务 · 已完成")
        # 当前查询在服务启动前就已发起，下一次查询才能读到运行状态。
        os.write(release, b"dead\nrunning\n")
        self.see("服务状态  运行中", "SubState=running", "➤ 启动服务")
        self.click("查询服务状态")
        os.write(release, b"error\n")
        self.see("运行中 · 上次读取", "状态查询失败", "启动服务 · 已完成")

    def test_host_check_interrupt_output_and_retry(self):
        hc = self.root / "hc"
        hc.write_text("""#!/bin/sh
echo check-start
if test -e "$HOME/hold"; then
  trap 'exit 130' INT
  sh -c 'trap "" INT; echo $$ > "$HOME/child-pid"; echo child-ready; exec sleep 10' &
  wait
  exit 1
fi
i=0; while [ "$i" -lt 40 ]; do echo "check-line-$i"; i=$((i + 1)); done
echo check-end >&2
""")
        hc.chmod(0o700)
        hold = self.root / "hold"
        hold.touch()
        self.start(80, 24)
        self.keys("/", "检查主机配置", "Enter")
        self.see("➤ 检查主机配置", "child-ready", "Ctrl+C 中断主机检查")
        self.tmux("resize-window", "-t", "fixture", "-x", "65", "-y", "18")
        self.see("主机检查仍在执行")
        self.keys("C-c")
        self.see("q 退出")
        self.tmux("resize-window", "-t", "fixture", "-x", "80", "-y", "24")
        self.see("检查主机配置 · 已中断", "child-ready")
        with self.assertRaises(ProcessLookupError):
            os.kill(int((self.root / "child-pid").read_text()), 0)
        hold.unlink()
        self.keys("Enter")
        self.see("检查主机配置 · 已完成", "展开输出")
        self.keys("Up", "Tab")
        self.click("展开输出")
        self.see("维护 / 检查主机配置 / 输出", "check-start")
        self.keys("/", "check-en", "Enter")
        self.see("check-end")
        self.keys("Escape")
        self.see("➤ 检查主机配置", "检查主机配置 · 已完成")

    def test_service_checks_keep_output_and_focus(self):
        self.set_modules(["multica", "magpie"])
        omp = self.root / "omp"
        omp.write_text("#!/bin/sh\ntest \"$1\" = --version && echo 'omp fixture-version'\n")
        omp.chmod(0o700)
        magpie = self.root / "magpie"
        magpie.write_text("""#!/bin/sh
test "$1" = healthcheck || exit 2
echo called >> "$HOME/health-calls"
while test -e "$HOME/hold"; do sleep .03; done
echo gateway-unreachable >&2
printf '%110s%s\\n' details long-line-end >&2
echo last-diagnostic >&2
exit 7
""")
        magpie.chmod(0o700)
        (self.root / "hold").touch()
        self.start(80, 24)
        self.keys("/", "检查执行环境", "Enter")
        self.see("Multica / 服务管理", "➤ 检查执行环境", "omp fixture-version")
        self.keys("/", "检查网关健康", "Enter")
        self.see("检查网关健康 · 执行中")
        self.keys("Enter", "Tab")
        self.see("返回内容")
        (self.root / "hold").unlink()
        self.see("Magpie / 服务管理", "检查网关健康 · 失败", "gateway-unreachable")
        self.click("展开输出")
        self.see("Magpie / 检查网关健康 / 输出", "long-line-end", "last-diagnostic")
        self.keys("Escape")
        self.see("➤ 检查网关健康", "gateway-unreachable")
        self.assertEqual((self.root / "health-calls").read_text().splitlines(), ["called"])

    def test_tab_indicator_survives_mouse_release_during_transition(self):
        self.start(104, 24, motion="full")
        self.click("服务")
        self.see("➤ Mihomo")
        x, y = self.position("日志")
        self.tmux("send-keys", "-t", "fixture", "-l", f"\x1b[<0;{x};{y}M")
        frame = self.see("日志来源")
        self.assertEqual(frame.splitlines()[y].find("━"), x - 1)
        self.tmux("send-keys", "-t", "fixture", "-l", f"\x1b[<0;{x};{y}m")
        frame = self.see("━━━━")
        self.assertEqual(frame.splitlines()[y].find("━━━━"), x - 1)

        self.keys("Tab", "Left")
        self.see("›服务", "日志来源")
        self.keys("Enter")
        self.see("➤ Mihomo")
        x, y = self.position("服务")
        frame = self.see("━━━━")
        self.assertEqual(frame.splitlines()[y].find("━━━━"), x - 1)

    def test_controls_in_detail_and_search(self):
        self.start(104, 24)
        self.search("停止服务", "没有匹配的本机操作")
        detail = self.services()
        self.assertNotIn("服务控制", detail)
        self.search("启动服务", "没有匹配的本机操作")
        for state, status, allowed, denied in (
            ("running", "运行中", "停止服务", "启动服务"),
            ("stopped", "已停止", "启动服务", "停止服务"),
        ):
            self.set_status(state)
            self.keys("r")
            self.assertNotIn(denied, self.see(status, allowed))
            self.search(allowed, f"Mihomo · {allowed}")
            self.search(denied, "没有匹配的本机操作")
        self.set_status("unknown")
        self.keys("Escape")
        self.see("➤ Mihomo", "未知")
        self.search("启动服务", "没有匹配的本机操作")

    def test_content_loading_and_refresh(self):
        self.set_status("running")
        self.start(80, 24)
        hold = self.root / "hold-status"
        hold.touch()
        self.keys("Right", "Right", "Enter")
        self.see("正在读取服务状态", "➤ Mihomo")
        self.click("➤ Mihomo")
        frame = self.see("服务 / Mihomo", "正在读取服务状态")
        self.assertNotIn("开机自启", frame)
        self.keys("/", "刷新状态", "Enter")
        self.keys("/", "刷新状态", "Enter")
        hold.unlink()
        self.see("运行中", "开机自启")
        self.assertEqual((self.root / "status-calls").read_text().splitlines(), ["read"])
        hold.touch()
        (self.root / "status").write_text(json.dumps({"state": "stopped", "running": False, "tun_device": "tun0"}))
        self.keys("r")
        self.see("正在刷新服务状态", "运行中", "开机自启")
        hold.unlink()
        self.see("已停止", "开机自启")
        (self.root / "status").write_text("invalid")
        self.keys("r")
        self.see("状态查询失败")
        self.keys("/", "打开网络诊断", "Enter")
        self.see("上次读取：进程 停止", "配置指定：tun0")

    def test_modal_mouse_and_confirmation_focus(self):
        prefix = "同名订阅" * 10
        (self.root / "subscriptions").write_text(json.dumps({
            "active_id": 1, "subscriptions": [{"id": 1, "name": prefix + "甲"}, {"id": 43, "name": prefix + "乙"}]
        }))
        self.start(104, 24)
        self.services()
        self.keys("/", "管理订阅")
        self.click("Mihomo · 管理订阅")
        self.see("› [ 取消 ]", "[ 管理订阅 ]")
        self.keys("Right")
        self.see("› [ 管理订阅 ]")
        self.keys("Left")
        self.click("维护")
        self.see("[ 取消 ]", "[ 管理订阅 ]")
        self.keys("Enter")
        self.see("服务 / Mihomo", "常用操作")
        self.click("管理订阅")
        self.click("[ 管理订阅 ]")
        self.click("#43")
        self.see("应用 #43「同名订阅", "[ 应用订阅 ]")
        self.click("[ 取消 ]")
        self.click("[d] 移除")
        self.see("移除 #43「同名订阅", "[ 移除订阅 ]")
        self.click("[ 取消 ]")
        self.see("#43", "[d] 移除")
        self.keys("Escape")
        self.see("服务 / Mihomo")

    def test_pause_at_eof_and_follow_lifecycle(self):
        self.set_modules(["mihomo", "multica"])
        self.start(104, 24)
        self.keys("Right", "Right", "Right", "Enter")
        self.see("日志来源", "➤ Mihomo")
        self.keys("Down")
        self.see("➤ Multica")
        self.keys("Up")
        self.see("➤ Mihomo")
        self.assertFalse(self.follows.exists())
        self.keys("Enter")
        self.see("record-A", "跟随中")
        self.keys("Space")
        self.see("已暂停", "record-A")
        with os.fdopen(os.open(self.root / "release", os.O_WRONLY | os.O_NONBLOCK), "w") as stream:
            stream.write("finish\n")
        self.assertNotIn("record-B", self.see("跟随已结束", "record-A"))
        self.keys("Space")
        self.see("跟随已结束", "record-B")
        self.assertEqual(len(self.follows.read_text().splitlines()), 1)
        self.keys("Escape")
        self.see("➤ Mihomo")
        self.keys("Enter")
        self.see("record-A", "跟随中")
        process = int(self.follows.read_text().splitlines()[-1])
        os.kill(process, 0)
        self.keys("Escape")
        self.see("➤ Mihomo")
        with self.assertRaises(ProcessLookupError):
            os.kill(process, 0)

    def test_wheel_preserves_list_selection_and_footer_actions(self):
        (self.root / "subscriptions").write_text(json.dumps({
            "active_id": 1, "subscriptions": [{"id": i, "name": f"source-{i:02d}"} for i in range(1, 21)]
        }))
        self.start(104, 24)
        self.click("帮助")
        self.click("[Esc] 返回")
        self.click("[/] 搜索", last=True)
        self.keys("管理订阅")
        self.click("[↵] 打开")
        self.click("[ 管理订阅 ]")
        self.see("➤ #1", "source-01")
        self.wheel(80, 15, "down", 9)
        self.assertNotIn("source-01", self.see("source-20"))
        self.keys("Enter")
        self.see("已是当前订阅", "source-20")
        self.wheel(80, 15, "up", 9)
        self.see("➤ #1", "source-01")
        self.click("[Esc] 返回")
        self.see("常用操作")

    def test_help_footer_from_header_focus(self):
        self.start(80, 24)
        self.keys("Tab", "Right", "?")
        frame = self.see("按键帮助", "[Esc] 返回")
        self.assertEqual(frame.splitlines()[-1].strip(), "[Esc] 返回")
        self.click("[Esc] 返回")
        self.see("配置状态", "›维护")

    def test_native_authorization_stays_in_alternate_screen(self):
        (self.root / "subscriptions").write_text('{"subscriptions":[]}')
        (self.root / "require-auth").touch()
        self.start(104, 24)
        self.services()
        for response in ("rejected", "interrupt", "accepted"):
            self.click("管理订阅")
            self.click("[ 管理订阅 ]")
            self.see("HMOPS / 系统授权", "fixture-auth>")
            if response == "interrupt":
                self.keys("C-c")
                self.see("操作已中断")
            else:
                self.keys("fixture-pass" if response == "accepted" else "wrong", "Enter")
                if response == "rejected":
                    frame = self.see("mihomoctl 操作未成功", "➤ 管理订阅")
                    self.assertEqual(self.tmux("display-message", "-pt", "fixture", "#{alternate_on}").strip(), "1")
                    self.assertNotIn("wrong", frame)
                else:
                    self.see("没有可显示的订阅")

    def test_subscription_link_paste_cancel_and_submit(self):
        (self.root / "subscriptions").write_text('{"subscriptions":[]}')
        self.start(80, 24)
        self.services()
        self.click("管理订阅")
        self.click("[ 管理订阅 ]")
        for cancel in (True, False):
            self.click("[a] 添加")
            self.keys("sample", "Enter")
            self.see("HTTPS 地址")
            url = "https://example.invalid/fixture-only"
            if not cancel:
                self.tmux("set-buffer", url + "\nsecond-line")
                self.tmux("paste-buffer", "-p", "-t", "fixture")
                self.see("请粘贴单行地址")
            self.tmux("set-buffer", url)
            self.tmux("paste-buffer", "-p", "-t", "fixture")
            frame = self.see("••••")
            self.assertNotRegex(frame, r"fixture-only|example\.invalid")
            if cancel:
                self.click("[Esc] 取消")
                self.see("没有可显示的订阅")
                self.assertFalse((self.root / "added").exists())
            else:
                hold = self.root / "hold-subscriptions"
                hold.touch()
                self.keys("C-c")
                self.click("[↵] 添加")
                self.see("已添加订阅，未应用或切换", "正在刷新列表")
                hold.unlink()
                self.see("已添加订阅，未应用或切换", "[r] 刷新")
                self.assertTrue((self.root / "added").exists())

    def test_edit_current_subscription_name_and_masked_url(self):
        (self.root / "subscriptions").write_text('{"active_id":43,"subscriptions":[{"id":43,"name":"source"}]}')
        self.start(80, 24)
        self.services()
        self.click("管理订阅")
        self.click("[ 管理订阅 ]")
        self.click("[e] 编辑")
        self.see("订阅名称  source")
        self.keys("2", "Enter")
        self.see("留空保留原地址")
        self.click("[↵] 保存")
        self.see("当前  source2", "已保存订阅 #43")
        self.keys("e", "Enter")
        self.see("编辑订阅  source2")
        self.tmux("set-buffer", "https://example.invalid/rotated")
        self.tmux("paste-buffer", "-p", "-t", "fixture")
        self.assertNotIn("rotated", self.see("••••"))
        self.keys("Enter")
        self.see("执行「更新当前配置」后应用新地址", "当前  source2")
        self.assertFalse((self.root / "applied").exists())

    def test_long_subscription_name_shows_edited_suffix_before_saving(self):
        name = "同名订阅" * 10 + "乙"
        (self.root / "subscriptions").write_text(json.dumps({"subscriptions": [{"id": 43, "name": name}]}))
        self.start(80, 24)
        self.services()
        self.click("管理订阅")
        self.click("[ 管理订阅 ]")
        self.click("[e] 编辑")
        self.see("订阅名称", "订阅乙▏")
        self.keys("BSpace", "x")
        self.see("订阅x▏")
        self.keys("Enter")
        self.see("编辑订阅", "订阅x", "留空保留原地址")

    def test_failed_subscription_change_can_refresh_in_place(self):
        data = self.root / "subscriptions"
        data.write_text(json.dumps({"subscriptions": [{"id": 43, "name": "obsolete"}]}))
        self.start(104, 24)
        self.services()
        self.click("管理订阅")
        self.click("[ 管理订阅 ]")
        self.see("#43")
        gate = self.root / "hold-auth"
        gate.touch()
        self.keys("d", "y")
        self.see("移除订阅中")
        self.keys("C-c")
        self.see("已请求中断")
        gate.unlink()
        self.see("操作已中断", "➤ #43", "[d] 移除")
        data.write_text(json.dumps({"active_id": 8, "subscriptions": [{"id": 8, "name": "current"}]}))
        self.click("[d] 移除")
        self.click("[ 移除订阅 ]")
        self.see("未找到指定订阅", "按 r 刷新列表", "➤ #43")
        self.keys("Enter")
        self.click("[r] 刷新")
        self.see("#8", "当前  current", "移除订阅失败：未找到指定订阅")

    def test_subscription_refresh_error_remains_visible_with_long_receipt(self):
        data = self.root / "subscriptions"
        name = "备用订阅" * 20
        data.write_text(json.dumps({"subscriptions": [{"id": 43, "name": name}]}))
        (self.root / "use-receipt").write_text(json.dumps({"message": f"配置无变化。 当前订阅：{name}（#43）。"}))
        self.start(80, 24)
        self.services()
        self.click("管理订阅")
        self.click("[ 管理订阅 ]")
        self.see("➤ #43")
        self.keys("Enter")
        data.write_text("invalid")
        self.click("[ 应用订阅 ]")
        self.see("列表未刷新：无法解析订阅列表", "配置无变化", "[r] 刷新")
        data.write_text(json.dumps({"active_id": 43, "subscriptions": [{"id": 43, "name": name}]}))
        self.keys("r")
        self.see("当前", "配置无变化", "[a] 添加")

    def test_stop_requires_go_ahead_and_fresh_status_for_next_control(self):
        self.set_status("running")
        self.start(104, 28)
        self.services()
        gate = self.root / "hold-auth"
        gate.touch()
        self.click("停止服务")
        self.click("[ 停止服务 ]")
        self.see("停止服务中")
        self.keys("C-c")
        self.see("已请求中断")
        gate.unlink()
        self.see("操作已中断", "中断当前代理连接")
        self.assertFalse((self.root / "applied").exists())

        hold = self.root / "hold-status"
        hold.touch()
        self.keys("Enter", "y")
        self.see("操作完成", "等待状态刷新", "➤ 停止服务")
        self.click("重启服务")
        self.keys("Enter")
        self.see("操作完成", "等待状态刷新", "➤ 停止服务")
        (self.root / "status").write_text("invalid")
        hold.unlink()
        self.see("操作完成", "状态查询失败", "运行中", "请先刷新状态")
        self.keys("Enter")
        self.set_status("stopped")
        self.keys("r")
        frame = self.see("操作完成", "➤ 启动服务")
        self.assertNotIn("等待状态刷新", frame)
        self.assertEqual((self.root / "applied").read_text().splitlines(), ["stop"])

    def test_mihomo_auth_returns_to_operation_after_password(self):
        self.set_status("running")
        (self.root / "require-auth").touch()
        hold = self.root / "hold-update"
        hold.touch()
        self.start(104, 24)
        self.services()
        self.click("更新当前配置")
        self.click("[ 更新当前配置 ]")
        self.see("系统授权", "fixture-auth>")
        self.keys("fixture-pass", "Enter")
        self.see("➤ 更新当前配置", "更新当前配置中")
        self.keys("Enter")
        self.tmux("resize-window", "-t", "fixture", "-x", "64", "-y", "18")
        self.see("请放大", "更新当前配置中", "Ctrl+C 中断")
        self.keys("C-c")
        self.see("已请求中断，等待操作结束")
        hold.unlink()
        self.tmux("resize-window", "-t", "fixture", "-x", "104", "-y", "24")
        self.see("配置已更新", "重新启动代理进程")
        self.click("重启服务")
        self.click("[ 重启服务 ]")
        self.see("➤ 重启服务", "mihomoctl 操作未成功")
        self.assertEqual((self.root / "applied").read_text().splitlines(), ["update", "restart"])

    def test_mihomo_interrupt_and_resize(self):
        self.set_status("running")
        (self.root / "require-auth").touch()
        (self.root / "wait-interrupt").touch()
        self.start(104, 28)
        self.services()
        self.click("重启服务")
        self.click("[ 重启服务 ]")
        self.see("fixture-auth>")
        self.tmux("resize-window", "-t", "fixture", "-x", "80", "-y", "28")
        self.keys("C-c")
        self.see("操作已中断", "➤ 重启服务")

        for cached in (False, True):
            with self.subTest(cached=cached):
                self.click("更新当前配置")
                self.click("[ 更新当前配置 ]")
                if not cached:
                    self.see("fixture-auth>")
                    self.keys("fixture-pass", "Enter")
                self.see("更新当前配置中", "Ctrl+C 中断")
                pid_file = self.root / "controller-pid"
                deadline = time.monotonic() + 5
                while not pid_file.exists() and time.monotonic() < deadline:
                    time.sleep(.03)
                pid = int(pid_file.read_text())
                pid_file.unlink()
                self.keys("C-c")
                self.see("操作已中断", "➤ 更新当前配置")
                with self.assertRaises(ProcessLookupError):
                    os.kill(pid, 0)

    def test_sigint_exits_idle_console(self):
        self.start(80, 24)
        self.tmux("set-option", "-p", "-t", "fixture", "remain-on-exit", "on")
        pid = int(self.tmux("display-message", "-pt", "fixture", "#{pane_pid}"))
        os.kill(pid, signal.SIGINT)
        deadline = time.monotonic() + 5
        while self.tmux("display-message", "-pt", "fixture", "#{pane_dead}").strip() != "1":
            if time.monotonic() > deadline:
                self.fail("SIGINT did not exit the idle console")
            time.sleep(.03)
        self.assertEqual(self.tmux("display-message", "-pt", "fixture", "#{pane_dead_status}").strip(), "0")

    def clean_tools(self):
        for name in ("mise", "docker", "sudo", "apt-get"):
            tool = self.root / name
            tool.write_text("""#!/bin/sh
echo "${0##*/} $*" >> "$HOME/calls"
echo "fixture $*" >&2
""")
            tool.chmod(0o700)
        return self.root / "calls"

    def test_clean_plan_is_static_and_explicit_flags_replace_defaults(self):
        calls = self.clean_tools()
        env = dict(os.environ, HOME=str(self.root), XDG_CONFIG_HOME=str(self.root), PATH=str(self.root))

        def plan(*flags):
            return subprocess.run([BINARY, "clean", *flags, "--plan"], env=env,
                                  text=True, capture_output=True)

        self.assertEqual(plan().stdout.splitlines(), ["mise prune --tools", "sudo apt-get autoclean"])
        self.assertEqual(plan("--docker", "--autoremove").stdout.splitlines(),
                         ["sudo apt-get autoremove", "docker system prune"])
        self.assertNotEqual(plan("--all").returncode, 0)
        self.manifest.write_text(json.dumps({"name": "mac", "system": "aarch64-darwin", "modules": []}))
        self.assertEqual(plan().stdout.splitlines(), ["mise prune --tools"])
        self.assertNotEqual(plan("--mise", "--apt").returncode, 0)
        self.assertFalse(calls.exists())

    def test_clean_selection_preview_and_confirmation(self):
        calls = self.clean_tools()
        self.start(80, 24)
        self.click("维护")
        self.click("清理空间")
        self.see("[✓] mise", "[✓] APT 过期缓存", "[ ] APT 无用依赖", "[ ] Docker")
        self.click("APT 无用依赖")
        self.click("Docker 未使用资源")
        self.keys("Enter")
        self.click("执行清理")
        self.see("› [ 取消 ]", "docker system prune")
        self.keys("Enter", "Escape")
        self.see("[✓] Docker")
        self.keys("Space", "Down", "Space", "Down", "Space", "Down", "Space", "Enter")
        self.see("请先选择清理项目")
        self.click("Docker 未使用资源")
        self.keys("Enter")
        self.see("docker system prune", "查看清理详情")
        self.click("执行清理")
        self.see("› [ 取消 ]")
        self.keys("Enter", "Escape")
        self.see("[✓] Docker")
        self.assertFalse(calls.exists())
        self.keys("Escape")
        self.see("➤ 清理空间")
        self.keys("/", "清理空间", "Enter", "Enter")
        self.see("mise prune --tools", "sudo apt-get autoclean")
        self.click("查看清理详情")
        self.see("fixture prune --tools --dry-run")
        self.keys("Escape")
        self.click("执行清理")
        self.click("[ 执行清理 ]")
        self.see("清理完成", "查看本次执行记录")
        self.assertEqual(calls.read_text().splitlines(),
                         ["mise prune --tools --dry-run", "mise prune --tools", "sudo apt-get autoclean"])

        self.keys("Escape")
        self.see("[✓] mise")
        self.keys("Enter")
        self.see("只读预览", "mise prune --tools", "➤ 查看清理详情")
        self.keys("Escape")
        self.see("[✓] mise")
        self.keys("Space", "Enter")
        frame = self.see("只读预览", "sudo apt-get autoclean", "查看上次执行记录")
        self.assertNotIn("mise prune", frame)
        self.click("查看上次执行记录")
        self.see("清理空间 / 执行记录", "fixture prune --tools")

    def test_clean_details_reuse_only_pending_matching_selection(self):
        calls = self.clean_tools()
        hold = self.root / "hold-preview"
        hold.touch()
        self.addCleanup(hold.unlink, missing_ok=True)
        with (self.root / "mise").open("a") as script:
            script.write('while test -e "$HOME/hold-preview"; do sleep .03; done\n')
        self.start(104, 28)
        self.keys("/", "清理空间", "Enter", "Enter")
        self.click("查看清理详情")
        self.see("读取中")
        self.keys("Escape")
        self.see("清理命令")
        self.keys("Escape")
        self.see("[✓] mise")
        self.keys("Space", "Enter", "Enter")
        self.see("仅清理已无法下载的软件包缓存")
        self.keys("Escape")
        self.see("清理命令")
        self.keys("Escape")
        self.see("[ ] mise")
        self.keys("Space", "Enter", "Enter")
        self.see("读取中")
        hold.unlink()
        self.see("fixture prune --tools --dry-run")
        self.keys("Escape")
        self.click("查看清理详情")
        self.see("fixture prune --tools --dry-run")
        self.assertEqual(calls.read_text().splitlines(), ["mise prune --tools --dry-run"] * 2)

    def test_sync_reports_pending_authorization_or_failed_activation(self):
        (self.root / ".config/home-manager").mkdir(parents=True)
        env = dict(os.environ, HOME=str(self.root), XDG_CONFIG_HOME=str(self.root),
                   PATH=f"{self.root}:{os.environ['PATH']}")
        for program, script in {"git": "exit 0", "hms": 'test "$HMOPS_NONINTERACTIVE" = 1 && exit "$STATUS"'}.items():
            path = self.root / program
            path.write_text("#!/bin/sh\n" + script + "\n")
            path.chmod(0o700)
        for code, message in (("77", "待授权"), ("70", "激活失败")):
            result = subprocess.run([BINARY, "sync", "--json"], check=False, capture_output=True,
                                    text=True, env={**env, "STATUS": code})
            self.assertNotEqual(result.returncode, 0)
            data = json.loads(result.stdout)
            self.assertEqual(data["step"], "hms")
            self.assertIn(message, data["reason"])

    def start_update(self, width, hms=None):
        (self.root / ".config/home-manager").mkdir(parents=True)
        programs = {
            "git": 'case "$1" in pull) echo fast-forward;; esac',
            "flu": '''test "$HMOPS_NONINTERACTIVE" = 1 || exit 1
echo lock-updated >&2
i=0; while [ "$i" -lt 80 ]; do echo "lock-line-$i"; i=$((i + 1)); done''',
            "hms": hms or '''trap 'exit 0' INT
stty -echo < /dev/tty || exit 1
i=1; while [ "$i" -le 8 ]; do echo "prepare-$i"; i=$((i + 1)); done
printf 'fixture-confirm> ' > /dev/tty
IFS= read -r reply < /dev/tty || exit 1
test "$reply" = "fixture-answer" && echo applied''',
            "mise": 'echo tools-updated; touch "$HOME/finished"',
        }
        for program, script in programs.items():
            path = self.root / program
            path.write_text("#!/bin/sh\n" + script + "\n")
            path.chmod(0o700)
        self.start(width, 24)
        self.keys("/", "日常更新", "Enter")
        self.click("执行此计划")
        self.click("[ 执行此计划 ]")
        self.see("fixture-confirm>")

    def test_update_live_output_and_step_receipts(self):
        self.start_update(104)
        self.tmux("resize-window", "-t", "fixture", "-x", "79", "-y", "24")
        self.see("更新仍在执行")
        self.tmux("resize-window", "-t", "fixture", "-x", "80", "-y", "24")
        self.see("prepare-8", "fixture-confirm>")
        self.keys("fixture-answer", "Enter")
        self.see("更新完成", "tools-updated")
        self.click("查看本次执行记录")
        self.see("fast-forward", "lock-updated")
        self.tmux("send-keys", "-t", "fixture", "-N", "100", "Down")
        self.see("prepare-8", "fixture-confirm>", "tools-updated")
        self.keys("/")
        self.keys("fixture-answer", "Enter")
        self.see("没有匹配行")

    def test_update_reports_pending_system_authorization(self):
        self.start_update(104, "echo 'fixture-confirm>'\nread reply\nexit 77")
        self.keys("Enter")
        self.see("更新已停止", "系统配置待授权", "未执行")
        self.assertFalse((self.root / "finished").exists())

    def test_update_interrupt_skips_remaining_steps(self):
        self.start_update(80)
        self.keys("C-c")
        self.see("已停止", "用户中断", "未执行", "更新全局工具")
        self.assertFalse((self.root / "finished").exists())

    def test_update_interrupt_in_small_window(self):
        self.start_update(80)
        self.tmux("resize-window", "-t", "fixture", "-x", "79", "-y", "24")
        self.see("更新仍在执行")
        self.keys("fixture-answer", "Enter")
        self.keys("C-c")
        self.see("其他操作已暂停")
        self.tmux("resize-window", "-t", "fixture", "-x", "80", "-y", "24")
        self.see("已停止", "用户中断")
        self.assertFalse((self.root / "finished").exists())

    def test_update_forwards_native_editing_keys(self):
        probe = self.root / "keys.py"
        probe.write_text("""import os, sys, tty
from pathlib import Path
tty.setraw(0)
print('fixture-confirm>', flush=True)
data = bytearray()
while not data.endswith(b'\\r'):
    data.extend(os.read(0, 1))
Path(sys.argv[1]).write_text(data.hex())
""")
        command = [sys.executable, str(probe)]
        self.start_update(104, "exec " + shlex.join([*command, str(self.root / "forwarded")]))
        self.tmux("new-window", "-d", "-t", "fixture", "-n", "native",
                  "exec " + shlex.join([*command, str(self.root / "native")]))
        self.see("fixture-confirm>", target="fixture:native")
        keys = ("M-f", "Delete", "Home", "End", "C-Left", "S-Right", "BSpace", "中", "Enter")
        self.tmux("send-keys", "-t", "fixture:native", *keys)
        self.keys(*keys)
        self.see("更新完成")
        self.assertEqual((self.root / "forwarded").read_text(), (self.root / "native").read_text())

    def test_wheel_pauses_logs_and_modal_owns_input(self):
        (self.root / "history").write_text("".join(f"log-{i:02d}\n" for i in range(40)))
        self.start(104, 24)
        self.keys("Right", "Right", "Right", "Enter", "Enter")
        self.see("record-A", "跟随中")
        self.wheel(95, 18, "up")
        self.assertNotIn("record-A", self.see("已暂停", "log-37"))
        self.keys("Tab", "/")
        self.see("↑↓ 选择")
        self.wheel(95, 18, "down", 10)
        self.keys("Escape")
        self.see("Mihomo / 服务日志", "[Tab] 返回内容")
        self.click("[Tab] 返回内容")
        self.assertNotIn("record-A", self.see("已暂停", "log-37"))
        self.click("[空格] 恢复")
        self.see("跟随中", "record-A")

    def test_leave_slow_plan_and_diff_reads(self):
        (self.root / ".config/home-manager").mkdir(parents=True)
        hold = self.root / "hold-reads"
        hold.touch()
        self.addCleanup(hold.unlink, missing_ok=True)
        for name, output in (("df", "volume 100 50 50 50% /"), ("git", "old-diff")):
            script = self.root / name
            guard = 'test "$1" = diff || exec /usr/bin/git "$@"' if name == "git" else ""
            script.write_text(f'''#!/bin/sh
{guard}
echo read >> "$HOME/{name}-calls"
while test -e "$HOME/hold-reads"; do sleep .03; done
echo "{output}"
''')
            script.chmod(0o700)
        self.start(104, 28)
        for _ in range(3):
            self.keys("/", "日常更新", "Enter")
            self.see("存储空间", "读取中")
            self.keys("/", "查看锁文件变更", "Enter")
            self.see("配置仓库 / 锁文件变更", "读取中")
            self.keys("Escape")
            self.see("存储空间", "读取中")
            self.keys("Escape")
            self.see("检查主机配置")
        self.keys("/", "日常更新", "Enter")
        self.see("存储空间", "读取中")
        self.keys("/", "查看锁文件变更", "Enter")
        self.see("配置仓库 / 锁文件变更", "读取中")
        hold.unlink()
        self.see("old-diff")
        self.keys("Escape")
        self.see("存储空间", "50%")
        for name in ("df", "git"):
            self.assertEqual((self.root / f"{name}-calls").read_text().splitlines(), ["read"])

    def test_wheel_scrolls_static_diff(self):
        repo = self.root / ".config/home-manager"
        repo.mkdir(parents=True)
        git = ["git", "-C", str(repo)]
        subprocess.run([*git, "init", "-q"], check=True)
        lock = repo / "flake.lock"
        lock.write_text("base\n")
        subprocess.run([*git, "add", "flake.lock"], check=True)
        subprocess.run([*git, "-c", "user.name=test", "-c", "user.email=test@example.org",
                        "-c", "commit.gpgsign=false", "commit", "-qm", "fixture"], check=True)
        lock.write_text("".join(f"change-{i:02d}\n" for i in range(40)))
        self.start(80, 24)
        self.keys("/", "查看锁文件变更", "Enter")
        self.see("diff --git", "+change-00")
        self.wheel(75, 12, "down", 25)
        self.assertNotIn("diff --git", self.see("+change-39"))
        self.wheel(75, 12, "up")
        self.assertNotIn("+change-39", self.see("+change-23"))

    def test_layout(self):
        for width, height in ((80, 24), (104, 24), (142, 50)):
            with self.subTest(size=(width, height)):
                self.start(width, height)
                self.services()
                self.keys("Down", "Down", "Enter")
                self.see("服务 / Mihomo / 服务日志", "record-A", "[Esc] 返回")
                self.keys("Escape")
                self.see("➤ 查看日志")
                self.tmux("kill-session", "-t", "fixture")


if __name__ == "__main__":
    unittest.main()
