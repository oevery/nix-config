use crossterm::event::KeyCode;
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::{env, sync::LazyLock};

pub(super) static RGB: LazyLock<bool> =
    LazyLock::new(|| matches!(env::var("COLORTERM").as_deref(), Ok("truecolor" | "24bit")));
pub(super) static PLAIN: LazyLock<bool> = LazyLock::new(|| env::var_os("NO_COLOR").is_some());

pub(super) fn brand() -> Style {
    if *PLAIN {
        Style::default()
    } else {
        Style::default().fg(if *RGB {
            Color::Rgb(67, 143, 144)
        } else {
            Color::Cyan
        })
    }
}

pub(super) fn shortcut(key: KeyCode, label: &'static str) -> Line<'static> {
    let cap = match key {
        KeyCode::Enter => "↵".into(),
        KeyCode::Char(' ') => "空格".into(),
        _ => key.to_string(),
    };
    let subtle = Style::default().add_modifier(Modifier::DIM);
    Line::from(vec![
        Span::styled("[", subtle),
        Span::styled(cap, brand().add_modifier(Modifier::BOLD)),
        Span::styled("]", subtle),
        Span::raw(format!(" {label}")),
    ])
}
