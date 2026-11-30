use super::*;

pub(in crate::screen) struct PageLayout {
    pub body: Rect,
    footer: Rect,
    pub notice: Rect,
}
impl PageLayout {
    pub fn new(bounds: Rect) -> Self {
        let area = dashboard::Layout::new(bounds.width, bounds.height).area;
        Self {
            body: Rect::new(area.x, 4, area.width, area.height.saturating_sub(7)),
            notice: Rect::new(area.x, area.bottom() - 3, area.width, 1),
            footer: Rect::new(area.x, area.bottom() - 2, area.width, 2),
        }
    }
    pub fn footer(&self, frame: &mut Frame, hits: &mut Hits, shortcuts: &[Shortcut]) {
        row(
            frame,
            self.footer,
            0,
            Line::styled(
                "─".repeat(self.footer.width.into()),
                Style::default().add_modifier(Modifier::DIM),
            ),
        );
        shortcut_row(frame, hits, after(self.footer, 1), shortcuts);
    }
}

pub(super) enum Shortcut {
    Hint(&'static str),
    Key(KeyCode, &'static str),
}

pub(super) fn shortcut_row(frame: &mut Frame, hits: &mut Hits, area: Rect, shortcuts: &[Shortcut]) {
    let entries: Vec<_> = shortcuts
        .iter()
        .map(|shortcut| match shortcut {
            Shortcut::Hint(text) => (
                Line::styled(*text, Style::default().add_modifier(Modifier::DIM)),
                None,
            ),
            Shortcut::Key(key, label) => (theme::shortcut(*key, label), Some(*key)),
        })
        .collect();
    let total: usize = entries.iter().map(|(line, _)| line.width()).sum();
    let gap = usize::from(area.width)
        .saturating_sub(total)
        .checked_div(entries.len().saturating_sub(1))
        .unwrap_or(0)
        .min(4) as u16;
    let mut x = area.x;
    for (line, key) in entries {
        let width = line.width() as u16;
        if x + width > area.right() {
            break;
        }
        let rect = Rect::new(x, area.y, width, 1);
        row(frame, rect, 0, line);
        if let Some(code) = key {
            hits.targets.push((rect, Hit::Key(code)));
        }
        x += width + gap.max(1);
    }
}

#[derive(Clone, Copy)]
pub(in crate::screen) enum Hit {
    Item(usize),
    Key(KeyCode),
}
#[derive(Default)]
pub(in crate::screen) struct Hits {
    targets: Vec<(Rect, Hit)>,
    content: Rect,
    list_offset: Option<usize>,
    start: usize,
    pub max_scroll: usize,
}
impl Hits {
    pub fn begin(&mut self, content: Rect, list_offset: Option<usize>) {
        self.targets.clear();
        self.content = content;
        self.list_offset = list_offset;
        self.start = 0;
        self.max_scroll = 0;
    }
    pub fn wheel(&self, x: u16, y: u16, delta: isize) -> Option<usize> {
        if self.max_scroll == 0 || !self.content.contains((x, y).into()) {
            return None;
        }
        Some(self.moved(delta))
    }
    pub fn moved(&self, delta: isize) -> usize {
        self.start.saturating_add_signed(delta).min(self.max_scroll)
    }
    pub(super) fn reader_start(&mut self, reader: &Reader, len: usize, height: u16) -> usize {
        self.max_scroll = len.saturating_sub(height.into());
        self.start = if reader.tail_view {
            self.max_scroll.saturating_sub(reader.offset)
        } else {
            reader.offset.min(self.max_scroll)
        };
        self.start
    }
    pub fn at(&self, x: u16, y: u16) -> Option<Hit> {
        self.targets
            .iter()
            .rev()
            .find(|(area, _)| area.contains((x, y).into()))
            .map(|(_, hit)| *hit)
    }
    pub fn item(&mut self, area: Rect, line: u16, index: usize) {
        if line < area.height {
            self.targets.push((
                Rect::new(area.x, area.y + line, area.width, 1),
                Hit::Item(index),
            ));
        }
    }
}

pub(super) struct SelectableList {
    area: Rect,
    focus: usize,
}
impl SelectableList {
    pub fn new(area: Rect, focus: usize) -> Self {
        Self { area, focus }
    }
    pub fn rows(&self, hits: &mut Hits, len: usize, mut draw: impl FnMut(usize, Rect)) {
        let height = usize::from(self.area.height);
        hits.max_scroll = len.saturating_sub(height);
        let start = hits
            .list_offset
            .unwrap_or_else(|| (self.focus + 1).saturating_sub(height))
            .min(hits.max_scroll);
        hits.start = start;
        for (line, index) in (start..len).take(self.area.height.into()).enumerate() {
            let rect = Rect::new(self.area.x, self.area.y + line as u16, self.area.width, 1);
            hits.item(rect, 0, index);
            draw(index, rect);
        }
    }
    pub fn labels(&self, frame: &mut Frame, hits: &mut Hits, labels: &[String], focused: bool) {
        self.rows(hits, labels.len(), |i, line| {
            item(frame, line, 0, &labels[i], focused && self.focus == i)
        });
    }
}

pub(super) struct Dialog {
    pub body: Rect,
    pub footer: Rect,
}
impl Dialog {
    pub fn open(
        frame: &mut Frame,
        hits: &mut Hits,
        title: &str,
        width: u16,
        height: u16,
        list_offset: Option<usize>,
    ) -> Self {
        let bounds = frame.area();
        let width = width.min(bounds.width.saturating_sub(6));
        let height = height.min(bounds.height.saturating_sub(4));
        let rect = Rect::new(
            (bounds.width - width) / 2,
            (bounds.height - height) / 2,
            width,
            height,
        );
        frame.buffer_mut().set_style(
            bounds,
            Style::default()
                .add_modifier(Modifier::DIM)
                .remove_modifier(Modifier::REVERSED | Modifier::BOLD),
        );
        frame.render_widget(Clear, rect);
        let panel = Block::bordered()
            .border_type(ratatui::widgets::BorderType::Rounded)
            .title(format!(" {title} "))
            .border_style(accent());
        let inner = panel.inner(rect);
        frame.render_widget(panel, rect);
        let width = inner.width - 4;
        let body = Rect::new(inner.x + 2, inner.y + 1, width, inner.height - 4);
        hits.begin(body, list_offset);
        Self {
            body,
            footer: Rect::new(inner.x + 2, inner.bottom() - 2, width, 1),
        }
    }
    pub fn buttons(&self, frame: &mut Frame, hits: &mut Hits, action: &str, confirm: bool) {
        let mut x = self.footer.right();
        for (label, active, key) in [
            (action, confirm, KeyCode::Char('y')),
            ("取消", !confirm, KeyCode::Esc),
        ] {
            let text = format!("{} [ {label} ]", if active { "›" } else { " " });
            let width = Line::raw(&text).width() as u16;
            x -= width;
            let rect = Rect::new(x, self.footer.y, width, 1);
            row(
                frame,
                rect,
                0,
                Line::styled(text, if active { accent() } else { Style::default() }),
            );
            hits.targets.push((rect, Hit::Key(key)));
            x -= 2;
        }
        let hint = Line::styled(
            "←→ 选择  ↵ 确认",
            Style::default().add_modifier(Modifier::DIM),
        );
        if hint.width() <= usize::from(x.saturating_sub(self.footer.x)) {
            row(frame, self.footer, 0, hint);
        }
    }
}

/// Convert dialog navigation to the existing cancel/execute actions for both keyboard and mouse.
pub(in crate::screen) fn confirmation_key(focus: &mut bool, key: KeyCode) -> KeyCode {
    match key {
        KeyCode::Tab | KeyCode::BackTab => {
            *focus = !*focus;
            KeyCode::Null
        }
        KeyCode::Left => {
            *focus = false;
            KeyCode::Null
        }
        KeyCode::Right => {
            *focus = true;
            KeyCode::Null
        }
        KeyCode::Enter if *focus => KeyCode::Char('y'),
        KeyCode::Enter => KeyCode::Esc,
        other => other,
    }
}

pub(super) fn loading(
    frame: &mut Frame,
    area: Rect,
    query: &StatusQuery,
    refreshing: bool,
    subject: &str,
    full: bool,
) {
    let Some(phase) = query.phase(full) else {
        return;
    };
    let glyph = if full {
        ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"][phase % 8]
    } else {
        "·"
    };
    let label = if refreshing {
        format!("正在刷新{subject}…")
    } else {
        format!("正在读取{subject}…")
    };
    row(
        frame,
        area,
        0,
        Line::styled(format!("{glyph} {label}"), theme::brand()),
    );
}
