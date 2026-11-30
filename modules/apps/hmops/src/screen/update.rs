use super::*;
use rustix::{
    event::{poll, PollFd, PollFlags},
    fs::{fcntl_setfl, OFlags},
    process::{ioctl_tiocsctty, kill_process_group, setsid, test_kill_process_group, Pid, Signal},
    termios::Winsize,
};
use std::{
    fs::File,
    io::Read,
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

fn winsize(rows: u16, cols: u16) -> Winsize {
    Winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

impl CommandPane {
    pub fn start(mut cmd: Command, interactive: bool, rows: u16, cols: u16) -> io::Result<Self> {
        let pty = rustix_openpty::openpty(None, Some(&winsize(rows, cols)))?;
        let terminal = File::from(pty.controller);
        fcntl_setfl(&terminal, OFlags::NONBLOCK)?;
        if interactive {
            cmd.stdin(pty.user.try_clone()?);
        }
        cmd.env("TERM", "dumb")
            .stdout(pty.user.try_clone()?)
            .stderr(pty.user);
        // After stdio redirection, attach /dev/tty to this pane for sudo and git.
        // Only session and terminal syscalls may run between fork and exec.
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
            kill_process_group(Pid::from_child(&self.child), Signal::Int)?;
            self.interrupt = Interrupt::Grace(Instant::now());
        }
        Ok(())
    }
    fn exit_status(&mut self) -> io::Result<Option<ExitStatus>> {
        let group = Pid::from_child(&self.child);
        if let Interrupt::Grace(started) = self.interrupt {
            // Keep the leader's PID reserved until the last signal to its group.
            if started.elapsed() < Duration::from_millis(350) {
                return Ok(None);
            }
            match kill_process_group(group, Signal::Kill) {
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

    pub fn poll(&mut self, interactive: bool, dirty: &mut bool) -> io::Result<Option<Reply<()>>> {
        if interactive {
            self.input()?;
        }
        let status = self.exit_status()?;
        let mut buf = [0; 8192];
        // Bound work per frame even when a build writes continuously.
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
                } else {
                    Err(status.to_string())
                }
            }));
        }
        Ok(None)
    }

    // Preserve the outer terminal's exact key sequences. Apply backpressure to
    // large pastes without blocking reads from a child that is also writing.
    fn input(&mut self) -> io::Result<()> {
        let stdin = io::stdin();
        let fd = if self.pending.is_empty() {
            PollFd::new(&stdin, PollFlags::IN)
        } else {
            PollFd::new(&self.terminal, PollFlags::OUT)
        };
        match poll(&mut [fd], 40) {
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
        // Expand the finished viewport so history and final rows form a single snapshot.
        self.parser
            .set_size(height.saturating_add(HISTORY as u16), width);
        self.parser.set_scrollback(HISTORY);
        let lines: Vec<_> = self
            .screen()
            .rows(0, u16::MAX)
            .take(self.screen().scrollback() + usize::from(height))
            .collect();
        lines.join("\n").trim_end().to_owned()
    }
}

impl Drop for CommandPane {
    fn drop(&mut self) {
        if matches!(self.interrupt, Interrupt::Grace(_))
            || matches!(self.child.try_wait(), Ok(None))
        {
            let _ = kill_process_group(Pid::from_child(&self.child), Signal::Kill);
            let _ = self.child.wait();
        }
    }
}
