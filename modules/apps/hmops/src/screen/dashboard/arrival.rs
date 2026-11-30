use super::*;

const MARK: [&str; 5] = [
    "█   █  █   █   ███   ████    ████",
    "█   █  ██ ██  █   █  █   █  █    ",
    "█████  █ █ █  █   █  ████    ███ ",
    "█   █  █   █  █   █  █          █",
    "█   █  █   █   ███   █      ████ ",
];

fn glint() -> Style {
    let style = strong();
    if *theme::PLAIN {
        style
    } else if *theme::RGB {
        style.fg(Color::Rgb(186, 249, 232))
    } else {
        style.fg(Color::LightCyan)
    }
}

pub(in crate::screen) fn arrival(frame: &mut Frame, progress: f64) {
    let size = frame.area();
    let width = MARK[0].chars().count() as u16;
    let left = (size.width - width) / 2;
    let top = (size.height - MARK.len() as u16) / 2;
    let sweep = progress / 0.55 * f64::from(width + 8) - 4.;
    // Reveal whole dashboard rows so a wipe never splits a wide glyph.
    let reveal = ((progress - 0.50) / 0.50).clamp(0., 1.);
    let first = (reveal * f64::from(size.height)).round() as u16;
    let buffer = frame.buffer_mut();
    for y in first..size.height {
        for x in 0..size.width {
            let cell = &mut buffer[(x, y)];
            cell.reset();
            let seed = (u32::from(x) + 977 * u32::from(y)).wrapping_mul(2654435761);
            if seed.rotate_left(11) % 119 == 0 {
                let phase = (f64::from(seed % 100) / 100. + progress * 1.6).fract();
                cell.set_char(if phase < 0.18 { '✧' } else { '·' })
                    .set_style(theme::brand().add_modifier(Modifier::DIM));
            }
        }
        if let Some(row) = y.checked_sub(top).and_then(|i| MARK.get(usize::from(i))) {
            for (offset, pixel) in row.chars().enumerate() {
                let cell = &mut buffer[(left + offset as u16, y)];
                cell.reset();
                if pixel == ' ' {
                    continue;
                }
                let distance = sweep - offset as f64 - f64::from(y - top) * 0.5;
                let (ch, style) = if distance < -2. {
                    ('░', theme::brand().add_modifier(Modifier::DIM))
                } else if distance < 2. {
                    ('▓', glint())
                } else {
                    (pixel, ink())
                };
                cell.set_char(ch).set_style(style);
            }
        }
    }
}
