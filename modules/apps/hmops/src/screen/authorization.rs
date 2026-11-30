use super::*;
use std::io::{BufRead, BufReader, Read};
use std::process::ChildStdin;

// sudo reads passwords from the tty. After the optional input line, stdin
// carries the go-ahead and subsequent interrupt for this operation.
enum Event {
    Prompt(mpsc::Sender<()>),
    Authorized(ChildStdin),
    Finished(Reply<Vec<u8>>),
}

pub(super) struct Task {
    events: Receiver<Event>,
    control: Option<ChildStdin>,
    cancelling: bool,
}

pub(super) enum Progress {
    Waiting,
    Resumed,
    NotStarted(String),
    Finished(Reply<Vec<u8>>),
}

impl Task {
    pub fn start(program: &'static str, args: Vec<String>, input: Option<String>) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = (|| {
                if let Some(output) = attempt(program, &args, input.as_deref(), false, &tx)? {
                    return Ok(output);
                }
                let (ready, wait) = mpsc::channel();
                tx.send(Event::Prompt(ready)).map_err(|_| "界面已关闭")?;
                wait.recv().map_err(|_| "授权已取消")?;
                attempt(program, &args, input.as_deref(), true, &tx)?.ok_or("授权未完成".into())
            })();
            let _ = tx.send(Event::Finished(result));
        });
        Self {
            events: rx,
            control: None,
            cancelling: false,
        }
    }

    pub fn interrupt(&mut self) -> io::Result<()> {
        if self.cancelling {
            return Ok(());
        }
        self.cancelling = true;
        if let Some(control) = &mut self.control {
            match control.write_all(b"\x03") {
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => (),
                result => result?,
            }
        }
        Ok(())
    }

    fn finished(&self, result: Reply<Vec<u8>>) -> Progress {
        if self.control.is_none() {
            let reason = if self.cancelling {
                "操作已中断".into()
            } else {
                result.err().unwrap_or_else(|| "操作未放行".into())
            };
            Progress::NotStarted(reason)
        } else {
            Progress::Finished(result)
        }
    }

    pub fn hint(&self) -> &'static str {
        if self.cancelling {
            "已请求中断，等待操作结束"
        } else {
            "Ctrl+C 中断"
        }
    }

    pub fn poll(&mut self, display: &mut Display, title: &str) -> io::Result<Progress> {
        let event = match self.events.try_recv() {
            Ok(event) => event,
            Err(TryRecvError::Empty) => return Ok(Progress::Waiting),
            Err(TryRecvError::Disconnected) => {
                return Ok(self.finished(Err("后台操作已中断".into())))
            }
        };
        let event = match event {
            Event::Prompt(_) if self.cancelling => {
                return Ok(self.finished(Err("操作已中断".into())))
            }
            Event::Prompt(ready) => {
                let (event, interrupted) = display.authorize(title, || {
                    ready.send(()).ok()?;
                    self.events.recv().ok()
                })?;
                if interrupted {
                    self.cancelling = true;
                    if !matches!(event, Some(Event::Authorized(_))) {
                        return Ok(self.finished(Err("操作已中断".into())));
                    }
                }
                event
            }
            other => Some(other),
        };
        match event {
            Some(Event::Authorized(mut control)) => {
                // Dropping the pipe before sending G cancels without starting work.
                if !self.cancelling {
                    match control.write_all(b"G") {
                        Ok(()) => self.control = Some(control),
                        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => (),
                        Err(e) => return Err(e),
                    }
                }
                Ok(Progress::Resumed)
            }
            Some(Event::Finished(result)) => Ok(self.finished(result)),
            _ => Ok(self.finished(Err("授权已中断".into()))),
        }
    }
}

fn attempt(
    program: &str,
    args: &[String],
    input: Option<&str>,
    terminal: bool,
    tx: &mpsc::Sender<Event>,
) -> Reply<Option<Vec<u8>>> {
    let mut cmd = Command::new(program);
    cmd.args(["--hmops-auth", if terminal { "terminal" } else { "cached" }])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if !terminal {
        cmd.env("LC_ALL", "C");
    }
    let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
    let stdout = child.stdout.take().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let (output, entered, bytes, written) = thread::scope(|scope| -> io::Result<_> {
        let reader = scope.spawn(move || -> io::Result<_> {
            let written = input.map(|value| writeln!(stdin, "{value}"));
            let mut reader = BufReader::new(stdout);
            let mut first = String::new();
            reader.read_line(&mut first)?;
            let entered = first.trim_end() == "HMOPS-AUTHORIZED";
            if entered {
                let _ = tx.send(Event::Authorized(stdin));
            }
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes)?;
            Ok((entered, bytes, written))
        });
        let output = child.wait_with_output()?;
        let (entered, bytes, written) = reader.join().unwrap()?;
        Ok((output, entered, bytes, written))
    })
    .map_err(|e| e.to_string())?;
    if !output.status.success() {
        if entered && output.status.code() == Some(130) {
            return Err("操作已中断".into());
        }
        let errors = String::from_utf8_lossy(&output.stderr);
        if !entered
            && !terminal
            && output.status.code() == Some(1)
            && errors.lines().last() == Some("sudo: a password is required")
        {
            return Ok(None);
        }
        // The controller's own errors are redacted; never surface arbitrary child output.
        let prefix = format!("{program}: ");
        let reason = errors.lines().find_map(|line| line.strip_prefix(&prefix));
        return Err(reason
            .map(clean)
            .unwrap_or_else(|| format!("{program} 操作未成功（{}）", output.status)));
    }
    if !entered {
        return Err("未收到授权回执，请检查控制器版本".into());
    }
    if matches!(written, Some(Err(_))) {
        return Err("未能发送操作输入".into());
    }
    Ok(Some(bytes))
}
