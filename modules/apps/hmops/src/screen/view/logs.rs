use super::*;

pub(super) fn sources(
    frame: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    items: &[ActionId],
    state: &State,
) {
    row(frame, area, 0, Line::styled("日志", bold()));
    dashboard::section(frame, after(area, 2), "日志来源");
    let list = after(area, 3);
    let entries: Vec<_> = items
        .iter()
        .filter_map(|action| {
            let Logs(module) = action else { return None };
            let description = match module {
                Module::Mihomo => "代理服务与内核日志",
                Module::Multica => "后台任务日志",
                Module::Magpie => "网关服务日志",
            };
            Some((module.name().to_owned(), description))
        })
        .collect();
    if entries.is_empty() {
        row(frame, list, 0, "本机未配置日志来源");
    } else {
        described_items(frame, hits, list, &entries, state);
    }
}

pub(super) fn reader(
    frame: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    reader: &Reader,
) -> Vec<Shortcut> {
    row(frame, area, 0, Line::styled(reader.title.clone(), bold()));
    let mut status = match (reader.live(), reader.paused) {
        (false, true) => "跟随已结束 · 已暂停",
        (false, false) => "跟随已结束",
        (true, true) => "已暂停",
        (true, false) => "跟随中",
    }
    .to_owned();
    if reader.editing || !reader.filter.is_empty() {
        status.push_str(" · 筛选：");
        status.push_str(&reader.filter);
        if reader.editing {
            status.push('▏');
        }
    }
    row(frame, area, 1, status);
    let mut data = after(area, 2);
    if !reader.notice.is_empty() {
        row(frame, data, 0, reader.notice.clone());
        data = after(data, 1);
    }
    let lines = reader.matching();
    let start = hits.reader_start(reader, lines.len(), data.height);
    if !lines.is_empty() {
        let end = (start + usize::from(data.height)).min(lines.len());
        for (index, line) in lines[start..end].iter().enumerate() {
            row(frame, data, index as u16, clean(line));
        }
    } else if !reader.lines.is_empty() {
        row(frame, data, 0, "没有匹配的日志");
    } else if reader.notice.is_empty() {
        row(frame, data, 0, "暂无记录");
    }
    if reader.editing {
        return vec![Key(Enter, "应用筛选"), Key(Esc, "结束输入")];
    }
    let mut hint = vec![Hint("↑↓ 翻阅"), Key(Char('/'), "筛选")];
    if reader.live() || reader.paused {
        hint.push(Key(Char(' '), if reader.paused { "恢复" } else { "暂停" }));
    }
    match reader.kernel {
        Some(false) => hint.push(Key(Char('l'), "内核日志")),
        Some(true) => hint.push(Key(Char('l'), "服务日志")),
        None => {}
    }
    hint.push(Key(Esc, "返回"));
    hint
}
