use super::*;
use rustix::{
    event::{poll, PollFd, PollFlags, Timespec},
    fs::{fcntl_setfl, OFlags},
    process::{ioctl_tiocsctty, kill_process_group, setsid, test_kill_process_group, Pid, Signal},
    termios::Winsize,
};
use std::{
    fs::File,
    io::Read,
    num::NonZeroU16,
    os::unix::process::CommandExt,
    process::{Child, ExitStatus},
};

const HISTORY: usize = 256;

pub(super) enum Worker {
    Check(Receiver<Reply<()>>),
    Command(CommandPane),
}

pub(super) struct Receipt {
    pub label: &'static str,
    pub result: Option<Reply<()>>,
    pub output: String,
}

impl Receipt {
    pub fn text(&self) -> String {
        let mut text = match &self.result {
            Some(Ok(())) => format!("✓ {}", self.label),
            Some(Err(reason)) => format!("× {reason}"),
            None => format!("— {} · 未执行", self.label),
        };
        if !self.output.is_empty() {
            text.push('\n');
            text.push_str(&self.output);
        }
        text
    }
}

pub(super) struct CommandPane {
    child: Child,
    terminal: File,
    parser: Box<vt100::Parser>,
    interrupt: Interrupt,
    pending: Vec<u8>,
}

enum Interrupt {
    None,
    Forwarded,
    Grace(Instant),
    Killing,
}

impl CommandPane {
    pub fn start(mut cmd: Command, interactive: bool, rows: u16, cols: u16) -> io::Result<Self> {
        let rows = NonZeroU16::new(rows).unwrap_or(NonZeroU16::MIN);
        let cols = NonZeroU16::new(cols).unwrap_or(NonZeroU16::MIN);
        let size = Winsize {
            ws_row: rows.get(),
            ws_col: cols.get(),
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let pty = rustix_openpty::openpty(None, Some(&size))?;
        let terminal = File::from(pty.controller);
        fcntl_setfl(&terminal, OFlags::NONBLOCK)?;
        if interactive {
            cmd.stdin(pty.user.try_clone()?);
        }
        cmd.env("TERM", "dumb")
            .stdout(pty.user.try_clone()?)
            .stderr(pty.user);
        // 重定向标准流后，将交互窗格设为控制终端，供 sudo 和 git 通过 /dev/tty 访问。
        // fork 与 exec 之间只执行会话和终端相关的系统调用。
        unsafe {
            cmd.pre_exec(move || {
                setsid()?;
                if interactive {
                    ioctl_tiocsctty(std::os::fd::BorrowedFd::borrow_raw(2))?;
                }
                Ok(())
            });
        }
        Ok(Self {
            child: cmd.spawn()?,
            terminal,
            parser: Box::new(vt100::Parser::new(rows, cols, HISTORY)),
            interrupt: Interrupt::None,
            pending: Vec::new(),
        })
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        if matches!(self.interrupt, Interrupt::None) && self.child.try_wait()?.is_none() {
            kill_process_group(Pid::from_child(&self.child), Signal::INT)?;
            self.interrupt = Interrupt::Grace(Instant::now());
        }
        Ok(())
    }
    fn exit_status(&mut self) -> io::Result<Option<ExitStatus>> {
        let group = Pid::from_child(&self.child);
        if let Interrupt::Grace(started) = self.interrupt {
            // 向进程组发出最后一个信号后才回收组长进程，避免其 PID 被提前复用。
            if started.elapsed() < Duration::from_millis(350) {
                return Ok(None);
            }
            match kill_process_group(group, Signal::KILL) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => self.interrupt = Interrupt::Killing,
                Err(err) => return Err(err.into()),
            }
        }
        let status = self.child.try_wait()?;
        if status.is_some() && matches!(self.interrupt, Interrupt::Killing) {
            match test_kill_process_group(group) {
                Ok(()) => return Ok(None),
                Err(rustix::io::Errno::SRCH) => {}
                Err(err) => return Err(err.into()),
            }
        }
        Ok(status)
    }
    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    pub fn poll(&mut self, step: Option<Step>, dirty: &mut bool) -> io::Result<Option<Reply<()>>> {
        if step.is_some_and(|step| step.interactive()) {
            self.input()?;
        }
        let status = self.exit_status()?;
        let mut buf = [0; 8192];
        // 限制每帧的读取量，避免构建持续输出时界面无法刷新。
        for _ in 0..32 {
            match self.terminal.read(&mut buf) {
                Ok(0) => {}
                Ok(n) => {
                    self.parser.process(&buf[..n]);
                    *dirty = true;
                    continue;
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err)
                    if err.kind() == io::ErrorKind::WouldBlock
                        || err.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {}
                Err(err) => return Err(err),
            }
            return Ok(status.map(|status| {
                if !matches!(self.interrupt, Interrupt::None) {
                    Err("用户中断".into())
                } else if status.success() {
                    Ok(())
                } else if let Some(reason) = step.and_then(|step| step.exit_reason(status)) {
                    Err(reason.into())
                } else {
                    Err(status.to_string())
                }
            }));
        }
        Ok(None)
    }

    // 原样转发外层终端的按键序列。粘贴大量文本时，等上一批写完再读下一批，
    // 以便同时读取子进程的输出。
    fn input(&mut self) -> io::Result<()> {
        let stdin = io::stdin();
        let fd = if self.pending.is_empty() {
            PollFd::new(&stdin, PollFlags::IN)
        } else {
            PollFd::new(&self.terminal, PollFlags::OUT)
        };
        let timeout = Timespec {
            tv_sec: 0,
            tv_nsec: 40_000_000,
        };
        match poll(&mut [fd], Some(&timeout)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => return Ok(()),
            Err(err) => return Err(err.into()),
            Ok(_) => {}
        }
        if self.pending.is_empty() {
            let mut buf = [0; 1024];
            let n = match rustix::io::read(&stdin, &mut buf) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => n,
                Err(rustix::io::Errno::INTR | rustix::io::Errno::AGAIN) => return Ok(()),
                Err(err) => return Err(err.into()),
            };
            let (width, height) = terminal::size()?;
            let interrupt = buf[..n].contains(&3);
            if interrupt {
                self.interrupt = Interrupt::Forwarded;
            }
            if view::fits(width, height) {
                self.pending.extend_from_slice(&buf[..n]);
            } else if interrupt {
                self.pending.push(3);
            } else {
                return Ok(());
            }
        }
        match self.terminal.write(&self.pending) {
            Ok(n) => {
                self.pending.drain(..n);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) => {}
            Err(err) => return Err(err),
        }
        Ok(())
    }

    pub fn transcript(&mut self) -> String {
        let (height, width) = self.screen().size();
        // 命令结束后扩大可视区域，将滚动历史和最后一屏合并为一份快照。
        let history = self.screen().scrollback_len() as u16;
        self.parser.set_size(height.saturating_add(history), width);
        let lines: Vec<_> = self.screen().rows(0, width.get()).collect();
        lines.join("\n").trim_end().to_owned()
    }
}

impl Drop for CommandPane {
    fn drop(&mut self) {
        if matches!(self.interrupt, Interrupt::Grace(_))
            || matches!(self.child.try_wait(), Ok(None))
        {
            let _ = kill_process_group(Pid::from_child(&self.child), Signal::KILL);
            let _ = self.child.wait();
        }
    }
}
