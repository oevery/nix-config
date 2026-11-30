use super::*;
use crossterm::{
    cursor::MoveTo,
    event::{DisableBracketedPaste, EnableBracketedPaste},
};
use rustix::termios::{tcgetattr, tcsetattr, LocalModes, OptionalActions, Termios};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub(super) enum Page {
    Authorization,
    Command,
}

pub(super) struct Display {
    pub ui: Terminal<CrosstermBackend<io::Stdout>>,
    pub badge: badge::Badge,
    cooked: Termios,
    interrupted: Arc<AtomicBool>,
    handler: signal_hook::SigId,
    paste: bool,
    mouse: bool,
}

impl Display {
    pub fn open(system: &str) -> io::Result<Self> {
        let cooked = tcgetattr(io::stdin())?;
        terminal::enable_raw_mode()?;
        execute!(io::stdout(), EnterAlternateScreen, EnableMouseCapture)?;
        let ui = Terminal::new(CrosstermBackend::new(io::stdout()))?;
        let interrupted = Arc::new(AtomicBool::new(false));
        // The child receives terminal SIGINT as usual; hmops must survive to restore the UI.
        let handler =
            signal_hook::flag::register(signal_hook::consts::SIGINT, interrupted.clone())?;
        Ok(Self {
            ui,
            badge: badge::Badge::new(system),
            cooked,
            interrupted,
            handler,
            paste: false,
            mouse: true,
        })
    }

    pub fn paste(&mut self, enabled: bool) -> io::Result<()> {
        if self.paste != enabled {
            if enabled {
                execute!(io::stdout(), EnableBracketedPaste)?;
            } else {
                execute!(io::stdout(), DisableBracketedPaste)?;
            }
            self.paste = enabled;
        }
        Ok(())
    }

    pub fn interrupted(&self) -> bool {
        self.interrupted.swap(false, Ordering::Relaxed)
    }

    pub fn mouse(&mut self, enabled: bool) -> io::Result<()> {
        if self.mouse != enabled {
            if enabled {
                execute!(io::stdout(), EnableMouseCapture)?;
            } else {
                execute!(io::stdout(), DisableMouseCapture)?;
            }
            self.mouse = enabled;
        }
        Ok(())
    }

    fn wait_for_return(&self) -> io::Result<()> {
        eprintln!("按 Enter 返回 hmops。\r");
        while !self.interrupted() {
            if !event::poll(Duration::from_millis(180))? {
                continue;
            }
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press
                    && (key.code == KeyCode::Enter
                        || (key.code == KeyCode::Char('c')
                            && key.modifiers.contains(KeyModifiers::CONTROL)))
                {
                    break;
                }
            }
        }
        Ok(())
    }

    pub fn native<T>(
        &mut self,
        page: Page,
        title: &str,
        work: impl FnOnce() -> Reply<T>,
    ) -> io::Result<Reply<T>> {
        let raw = tcgetattr(io::stdin())?;
        let mut mode = self.cooked.clone();
        if matches!(page, Page::Authorization) {
            mode.local_modes
                .remove(LocalModes::ECHO | LocalModes::ECHONL);
        }
        self.paste(false)?;
        self.badge.sync([None, None])?;
        self.mouse(false)?;
        self.ui.clear()?;
        match page {
            Page::Authorization => {
                self.ui.draw(|frame| view::authorization(frame, title))?;
            }
            Page::Command => {
                execute!(io::stdout(), MoveTo(0, 0), crossterm::cursor::Show)?;
                print!("HMOPS / {title}\r\n\r\n");
                io::stdout().flush()?;
            }
        }
        tcsetattr(io::stdin(), OptionalActions::Flush, &mode)?;
        let result = work();
        tcsetattr(io::stdin(), OptionalActions::Flush, &raw)?;
        let interrupted = self.interrupted();
        if !interrupted {
            match &result {
                Err(reason) => {
                    eprintln!("\r\n{reason}\r");
                    self.wait_for_return()?;
                }
                Ok(_) if matches!(page, Page::Command) => self.wait_for_return()?,
                _ => {}
            }
        }
        self.mouse(true)?;
        self.ui.clear()?;
        Ok(result.map_err(|reason| {
            if interrupted {
                format!("操作已中断：{reason}")
            } else {
                reason
            }
        }))
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.paste(false);
        signal_hook::low_level::unregister(self.handler);
    }
}
