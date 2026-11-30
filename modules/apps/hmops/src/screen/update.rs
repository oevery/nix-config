use super::*;
use rustix::{
    event::{poll, PollFd, PollFlags},
    fs::{fcntl_setfl, OFlags},
    process::{ioctl_tiocsctty, setsid},
    termios::Winsize,
};
use std::{fs::File, io::Read, os::unix::process::CommandExt, process::Child};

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
    interrupted: bool,
    pending: Vec<u8>,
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
    pub fn start(step: Step, rows: u16, cols: u16) -> Reply<Self> {
        let interactive = step.interactive();
        let mut cmd = step.command(interactive)?;
        (|| -> io::Result<Self> {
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
                interrupted: false,
                pending: Vec::new(),
            })
        })()
        .map_err(|err| format!("无法启动{}：{err}", step.label))
    }

    pub fn screen(&self) -> &vt100::Screen {
        self.parser.screen()
    }

    pub fn poll(&mut self, interactive: bool, dirty: &mut bool) -> io::Result<Option<Reply<()>>> {
        if interactive {
            self.input()?;
        }
        let status = self.child.try_wait()?;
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
                if self.interrupted {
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
            self.interrupted |= interrupt;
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
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
