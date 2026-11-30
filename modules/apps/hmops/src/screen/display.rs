use super::*;
use crossterm::event::{DisableBracketedPaste, EnableBracketedPaste};
use rustix::termios::{tcgetattr, tcsetattr, LocalModes, OptionalActions, Termios};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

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

    pub fn authorize<T>(&mut self, title: &str, work: impl FnOnce() -> T) -> io::Result<(T, bool)> {
        let raw = tcgetattr(io::stdin())?;
        let mut mode = self.cooked.clone();
        mode.local_modes
            .remove(LocalModes::ECHO | LocalModes::ECHONL);
        self.paste(false)?;
        self.badge.sync([None, None])?;
        self.mouse(false)?;
        self.ui.clear()?;
        self.ui.draw(|frame| view::authorization(frame, title))?;
        tcsetattr(io::stdin(), OptionalActions::Flush, &mode)?;
        let result = work();
        tcsetattr(io::stdin(), OptionalActions::Flush, &raw)?;
        let interrupted = self.interrupted();
        self.mouse(true)?;
        self.ui.clear()?;
        Ok((result, interrupted))
    }
}

impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.paste(false);
        signal_hook::low_level::unregister(self.handler);
    }
}
