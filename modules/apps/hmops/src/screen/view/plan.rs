use super::*;

pub(super) fn draw(
    frame: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    host: &Host,
    state: &State,
    mode: Mode,
    labels: &[String],
) {
    let title = match mode {
        Mode::Sync => "同步已锁定配置",
        Mode::Daily => "日常更新",
        Mode::All => "完整系统更新",
    };
    let steps = host.steps(mode);
    let report = if state.report_mode == Some(mode) {
        state.report.as_slice()
    } else {
        &[]
    };
    let stopped = report
        .iter()
        .find_map(|entry| entry.result.as_ref()?.as_ref().err());
    let status = if stopped.is_some() {
        "已停止"
    } else if state.job.is_some() {
        "执行中"
    } else if report.is_empty() {
        "只读预览"
    } else {
        "已完成"
    };
    row(
        frame,
        area,
        0,
        Line::from(vec![
            Span::styled(format!("{title}  "), bold()),
            Span::styled(status, accent()),
            Span::raw(
                state
                    .job
                    .as_ref()
                    .map(|job| {
                        format!(
                            "  {}/{}  ·  本步 {} 秒",
                            job.index + 1,
                            steps.len(),
                            job.elapsed
                        )
                    })
                    .unwrap_or_default(),
            ),
        ]),
    );
    row(
        frame,
        area,
        1,
        format!(
            "{}  ·  {} 个步骤  ·  {}",
            host.name,
            steps.len(),
            if mode == Mode::All {
                "包含宿主系统更新"
            } else {
                "不含宿主系统更新"
            }
        ),
    );

    let (timeline, context) = columns(area, frame.area().width >= 104, steps.len());
    dashboard::section(frame, timeline, "执行步骤");
    for (index, step) in steps.iter().enumerate() {
        let (label, style) = match report.get(index).map(|entry| &entry.result) {
            Some(Some(Ok(()))) => ("✓ 已完成", accent()),
            Some(Some(Err(_))) => (
                "× 失败  ",
                if *theme::PLAIN {
                    bold()
                } else {
                    bold().fg(Color::Red)
                },
            ),
            Some(None) => ("— 未执行", Style::default().add_modifier(Modifier::DIM)),
            _ if state.job.as_ref().is_some_and(|job| job.index == index) => ("▸ 执行中", accent()),
            _ => ("· 待执行", Style::default()),
        };
        row(
            frame,
            timeline,
            index as u16 + 1,
            Line::from(vec![
                Span::styled(label, style),
                Span::raw(format!("   {}", step.label)),
            ]),
        );
    }

    if let Some(job) = &state.job {
        dashboard::section(
            frame,
            context,
            &format!("步骤输出 · {}", steps[job.index].label),
        );
        let output = after(context, 1);
        if let Some(Worker::Command(pane)) = &job.worker {
            let screen = pane.screen();
            // Resize the viewport, keeping the step's terminal grid and history intact.
            let (y, x) = screen.cursor_position();
            let top = y.saturating_add(1).saturating_sub(output.height);
            let left = x.saturating_add(1).saturating_sub(output.width);
            for (i, text) in screen
                .rows(left, output.width)
                .skip(top.into())
                .take(output.height.into())
                .enumerate()
            {
                row(frame, output, i as u16, text);
            }
            if steps[job.index].interactive() && !screen.hide_cursor() && !output.is_empty() {
                frame.set_cursor_position((output.x + (x - left), output.y + (y - top)));
            }
        }
        return;
    }
    let mut actions = context.height.saturating_sub(labels.len() as u16 + 1);
    if let Some(last) = report.iter().rev().find(|entry| entry.result.is_some()) {
        dashboard::section(frame, context, &format!("步骤结果 · {}", last.label));
        let output = Rect {
            height: actions.saturating_sub(1),
            ..after(context, 1)
        };
        let lines: Vec<_> = last.output.lines().collect();
        let start = lines.len().saturating_sub(usize::from(
            output.height.saturating_sub(u16::from(stopped.is_some())),
        ));
        for (i, line) in lines[start..].iter().enumerate() {
            row(frame, output, i as u16, line.to_string());
        }
        if let Some(reason) = stopped {
            row(frame, output, (lines.len() - start) as u16, reason.clone());
        }
    } else {
        actions = actions.min(3);
        dashboard::section(frame, context, "存储空间");
        let mut volume = vec![Span::raw("Nix 卷  ")];
        if let Some((available, used)) = state.capacity {
            volume.extend(dashboard::usage_bar(used, 8));
            volume.push(Span::raw(format!(
                "  {used}% · 可用 {:.1} GiB",
                available as f64 / 1_048_576.0
            )));
        } else {
            volume.push(Span::raw("可用空间未知"));
        }
        row(frame, context, 1, Line::from(volume));
    }
    dashboard::section(frame, after(context, actions), "可用操作");
    SelectableList::new(after(context, actions + 1), state.focus).labels(
        frame,
        hits,
        labels,
        state.content_focused(),
    );
}

fn columns(area: Rect, wide: bool, count: usize) -> (Rect, Rect) {
    let content = after(area, 3);
    if wide {
        let width = 28;
        let context = Rect::new(
            content.x + width + 3,
            content.y,
            content.width - width - 3,
            content.height,
        );
        (Rect { width, ..content }, context)
    } else {
        (content, after(content, count as u16 + 1))
    }
}

pub(in crate::screen) fn output(size: ratatui::layout::Size, count: usize) -> Rect {
    let bounds = Rect::new(0, 0, size.width.max(80), size.height.max(24));
    let (_, context) = columns(PageLayout::new(bounds).body, bounds.width >= 104, count);
    after(context, 1)
}
