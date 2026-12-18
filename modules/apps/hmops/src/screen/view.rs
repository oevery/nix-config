use super::*;
mod components;
pub(super) use components::{confirmation_key, Hit, Hits};
use components::{loading, shortcut_row, Dialog, PageLayout, SelectableList, Shortcut};
use KeyCode::{Char, Enter, Esc};
use Shortcut::{Hint, Key};
mod logs;
mod plan;
pub(super) use plan::output as plan_output;
mod services;
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Wrap},
    Frame,
};
fn accent() -> Style {
    theme::brand().add_modifier(Modifier::BOLD)
}
fn bold() -> Style {
    Style::default().add_modifier(Modifier::BOLD)
}
fn row(frame: &mut Frame, area: Rect, line: u16, text: impl Into<Line<'static>>) {
    if line < area.height {
        frame.render_widget(
            Paragraph::new(text.into()),
            Rect::new(area.x, area.y + line, area.width, 1),
        );
    }
}
fn after(area: Rect, top: u16) -> Rect {
    let offset = area.height.min(top);
    Rect::new(area.x, area.y + offset, area.width, area.height - offset)
}
fn flag(value: &Value, key: &str, yes: &'static str, no: &'static str) -> &'static str {
    match value[key].as_bool() {
        Some(true) => yes,
        Some(false) => no,
        None => "未知",
    }
}
fn item(frame: &mut Frame, area: Rect, line: u16, label: &str, active: bool) {
    row(
        frame,
        area,
        line,
        Line::styled(
            format!("{} {label}", if active { "➤" } else { " " }),
            if active { accent() } else { Style::default() },
        ),
    );
}
fn list_item(frame: &mut Frame, area: Rect, index: usize, label: &str, state: &State) {
    let selected = state.content_focused() && state.focus == index;
    let line = 0;
    item(frame, area, line, label, selected);
    if selected
        && line < area.height
        && matches!(state.transition, Some((Transition::ReturnRow, _)))
    {
        let width = usize::from(area.width).min(Line::raw(label).width() + 2) as u16;
        frame.buffer_mut().set_style(
            Rect::new(area.x, area.y + line, width, 1),
            accent().add_modifier(Modifier::REVERSED),
        );
    }
}
fn maintenance(frame: &mut Frame, hits: &mut Hits, area: Rect, items: &[ActionId], state: &State) {
    let entries: Vec<_> = items
        .iter()
        .map(|action| {
            let description = match action {
                Plan(Mode::Sync) => "预览按锁文件同步配置的步骤",
                Plan(Mode::Daily) => "预览配置和工具更新，不含系统升级",
                Diff => "对比工作区与当前提交的锁文件",
                Plan(Mode::All) => "预览日常更新及宿主系统升级",
                Check => "运行主机配置检查并查看结果",
                Clean => "选择清理项目并预览命令",
                _ => "",
            };
            (action.index_label(), description)
        })
        .collect();
    described_items(frame, hits, area, &entries, state);
    let receipt = after(area, entries.len() as u16 + 2);
    let body = after(receipt, 1);
    match &state.host_check {
        Some(HostCheck::Running(pane)) => {
            dashboard::section(frame, receipt, "检查主机配置 · 执行中");
            terminal_output(frame, body, pane, false);
        }
        Some(HostCheck::Finished(result, output)) => {
            let status = match result {
                Ok(()) => "已完成".into(),
                Err(reason) if reason == "用户中断" => "已中断".into(),
                Err(reason) => format!("失败 · {reason}"),
            };
            dashboard::section(frame, receipt, &format!("检查主机配置 · {status}"));
            output_preview(frame, hits, body, output);
        }
        None => {}
    }
}
fn terminal_output(frame: &mut Frame, output: Rect, pane: &CommandPane, interactive: bool) {
    let screen = pane.screen();
    // 只调整可视区域，保留当前步骤的终端网格和滚动历史。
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
    if interactive && !screen.hide_cursor() && !output.is_empty() {
        frame.set_cursor_position((output.x + (x - left), output.y + (y - top)));
    }
}
fn output_preview(frame: &mut Frame, hits: &mut Hits, body: Rect, text: &str) {
    let preview = Paragraph::new(text).wrap(Wrap { trim: false });
    let height = body.height.min(2);
    let more = preview.line_count(body.width) > usize::from(height);
    frame.render_widget(preview, Rect { height, ..body });
    if more {
        shortcut_row(
            frame,
            hits,
            after(body, height),
            &[Key(Char('o'), "展开输出")],
        );
    }
}
fn described_items(
    frame: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    entries: &[(String, &'static str)],
    state: &State,
) {
    let column = entries
        .iter()
        .map(|(name, _)| Line::raw(name.as_str()).width())
        .max()
        .unwrap_or(0)
        + 6;
    let paired = entries
        .iter()
        .all(|(_, note)| column + Line::raw(*note).width() <= usize::from(area.width));
    SelectableList::new(area, state.focus).rows(hits, entries.len(), |index, rect| {
        let (name, note) = &entries[index];
        let selected = state.focus == index;
        let active = state.content_focused() && selected;
        list_item(frame, rect, index, name, state);
        let style = if active {
            theme::brand()
        } else {
            Style::default()
        };
        if paired {
            let column = column as u16;
            row(
                frame,
                Rect {
                    x: area.x + column,
                    width: area.width - column,
                    ..rect
                },
                0,
                Line::styled(*note, style),
            );
        } else if selected {
            frame.render_widget(
                Paragraph::new(*note).style(style).wrap(Wrap { trim: true }),
                after(area, entries.len() as u16 + 1),
            );
        }
    });
}
fn path(frame: &mut Frame, area: Rect, state: &State) {
    let width = area.width;
    let end = width.saturating_sub(7);
    let middle = width / 2;
    let first = 3;
    let secs = state.opened.elapsed().as_secs_f64();
    let phase = if state.motion == "full" {
        (secs / 0.42).min(1.0)
    } else {
        1.0
    };
    let pos = |target: u16| {
        (f64::from(middle)
            + (f64::from(target) - f64::from(middle)) * (1.0 - (1.0 - phase).powi(2)))
        .round() as u16
    };
    let success = matches!(state.outlet, Outlet::Receipt(_, Ok(())));
    let waiting = matches!(state.outlet, Outlet::Waiting(..));
    let pulse =
        middle + ((secs * 10.0) as u64 % u64::from(end.saturating_sub(middle).max(1))) as u16;
    let line = (0..width)
        .map(|col| {
            let ch = if col == pos(first) {
                if state.mihomo_value()["running"].as_bool() == Some(true) {
                    "●"
                } else {
                    "○"
                }
            } else if col == middle {
                "◇"
            } else if col == pos(end) {
                if success {
                    "◆"
                } else {
                    "◇"
                }
            } else if col < pos(first) || col > pos(end) {
                " "
            } else if waiting && state.motion == "full" && col == pulse {
                "▸"
            } else if success && col >= middle {
                "─"
            } else {
                "┄"
            };
            Span::styled(
                ch,
                if ch == "◇" || ch == "┄" {
                    Style::default()
                } else {
                    accent()
                },
            )
        })
        .collect::<Vec<_>>();
    row(frame, area, 0, Line::from(line));
    if phase > 0.9 {
        for (pos, text) in [(first, "进程"), (middle, "接口"), (end, "回执")] {
            row(
                frame,
                Rect {
                    x: area.x + pos.saturating_sub(2),
                    width: 8,
                    ..area
                },
                1,
                text,
            );
        }
    }
    let snapshot = &state.services[&Module::Mihomo];
    let source = if snapshot.error.is_some() && !snapshot.value.is_null() {
        "上次读取："
    } else {
        ""
    };
    row(
        frame,
        area,
        3,
        format!(
            "{source}进程 {}   配置指定：{}",
            flag(&snapshot.value, "running", "运行", "停止"),
            snapshot.value["tun_device"].as_str().unwrap_or("未提供")
        ),
    );
    let (text, style) = match &state.outlet {
        Outlet::Idle => (
            "尚未发出探测；接口归属需自行确认。".into(),
            Style::default(),
        ),
        Outlet::Waiting(name, _) => (format!("◈ {name} · 等待 HTTPS 回执"), accent()),
        Outlet::Receipt(name, Ok(())) => {
            (format!("✓ {name} · 本次接口请求收到 HTTPS 204"), accent())
        }
        Outlet::Receipt(name, Err(reason)) => (
            format!("× {name} · {reason}"),
            Style::default().fg(Color::Red),
        ),
    };
    frame.render_widget(
        Paragraph::new(text).style(style).wrap(Wrap { trim: false }),
        Rect {
            height: 2.min(area.height.saturating_sub(4)),
            ..after(area, 4)
        },
    );
}
fn route(frame: &mut Frame, hits: &mut Hits, area: Rect, host: &Host, state: &State) {
    let items = state.items(host);
    let labels = items
        .iter()
        .map(|id| id.label().to_owned())
        .collect::<Vec<_>>();
    match state.route {
        Route::Home => unreachable!("首页单独布局"),
        Route::Logs => logs::sources(frame, hits, area, &items, state),
        Route::Maintenance | Route::Services => {
            dashboard::section(frame, area, state.route.section().label());
            if items.is_empty() {
                row(frame, area, 2, "本机没有配置此栏目的项目");
            } else if state.route == Route::Services {
                if let Some(query) = state.content_query() {
                    loading(
                        frame,
                        after(area, 1),
                        query,
                        state.services.values().any(|s| !s.value.is_null()),
                        "服务状态",
                        state.motion == "full",
                    );
                }
                services::list(frame, hits, after(area, 2), &items, state);
            } else {
                maintenance(frame, hits, after(area, 2), &items, state);
            }
        }
        Route::Module(module, tab) => {
            if module == Module::Mihomo && tab == Tab::Overview {
                services::overview(frame, hits, area, &items, state);
                return;
            }
            if module != Module::Mihomo {
                services::detail(frame, hits, area, module, &labels, state);
                return;
            }
            row(frame, area, 0, Line::styled("Mihomo / 网络诊断", bold()));
            path(frame, after(area, 2), state);
            SelectableList::new(after(area, 8), state.focus).labels(
                frame,
                hits,
                &labels,
                state.content_focused(),
            );
        }
        Route::Cleanup(choices) => {
            dashboard::section(frame, area, "清理空间");
            let options: Vec<_> = choices
                .options()
                .map(|index| choices.choice(index))
                .collect();
            if options.is_empty() {
                row(frame, area, 2, "本机没有可用的清理工具");
            } else {
                described_items(frame, hits, after(area, 2), &options, state);
            }
        }
        Route::Plan(mode) => plan::draw(frame, hits, area, host, state, mode, &labels),
    }
}
pub(super) fn fits(width: u16, height: u16) -> bool {
    width >= 80 && height >= 24
}
pub(super) fn authorization(frame: &mut Frame, title: &str) {
    let area = frame.area();
    if !fits(area.width, area.height) {
        row(frame, area, 0, "HMOPS / 系统授权");
        frame.set_cursor_position((0, 1.min(area.height.saturating_sub(1))));
        return;
    }
    let dialog = Dialog::open(
        frame,
        &mut Hits::default(),
        "HMOPS / 系统授权",
        68,
        13,
        None,
    );
    row(
        frame,
        dialog.body,
        0,
        Line::styled(title.to_owned(), bold()),
    );
    row(frame, dialog.body, 1, "请按 sudo 提示完成授权。");
    row(frame, dialog.footer, 0, "Ctrl+C 中断");
    frame.set_cursor_position((dialog.body.x, dialog.body.y + 3));
}
fn search_popup(
    frame: &mut Frame,
    hits: &mut Hits,
    host: &Host,
    state: &State,
    text: &str,
    pick: usize,
) {
    let dialog = Dialog::open(frame, hits, "搜索", 72, 15, state.palette_scroll);
    let inner = dialog.body;
    let input = format!("{text}▏");
    let scroll = Line::raw(&input)
        .width()
        .saturating_sub(usize::from(inner.width));
    frame.render_widget(
        Paragraph::new(input).scroll((0, scroll as u16)),
        Rect { height: 1, ..inner },
    );
    let results = state
        .search(host, text)
        .into_iter()
        .map(|id| {
            let module = id
                .module()
                .map(|module| format!("{} · ", module.name()))
                .unwrap_or_default();
            let mut label = format!("{}  /  {module}{}", id.section().label(), id.label());
            if let Some(hint) = state.control_hint(id) {
                label.push_str(" · ");
                label.push_str(hint);
            }
            label
        })
        .collect::<Vec<_>>();
    if results.is_empty() {
        row(frame, inner, 2, "没有匹配的本机操作");
    } else {
        SelectableList::new(after(inner, 2), pick).labels(frame, hits, &results, true);
    }
    shortcut_row(
        frame,
        hits,
        dialog.footer,
        &[Hint("↑↓ 选择"), Key(Enter, "打开"), Key(Esc, "返回")],
    );
}
pub(super) fn draw(
    frame: &mut Frame,
    host: &Host,
    state: &State,
    hits: &mut Hits,
    graphic: bool,
    system_graphic: bool,
    slide: Option<(dashboard::Target, f64)>,
) {
    let bounds = frame.area();
    if !fits(bounds.width, bounds.height) {
        row(frame, bounds, 0, "请放大到至少 80×24");
        let hint = if let Some((operation, task)) = &state.privileged {
            row(frame, bounds, 2, format!("{}中…", operation.title()));
            task.hint()
        } else {
            match &state.job {
                Some(_) if matches!(state.report_mode, Some(Mode::Clean(_))) => {
                    "清理仍在执行 · Ctrl+C 中断"
                }
                Some(job) if job.steps[job.index].interactive() => "更新仍在执行 · Ctrl+C 中断",
                Some(_) => "更新仍在执行",
                None if state.checking_host() => "主机检查仍在执行 · Ctrl+C 中断",
                None => "q 退出；其他操作已暂停",
            }
        };
        row(frame, bounds, 1, hint);
        return;
    }
    dashboard::header(frame, state, graphic, slide);
    let page = PageLayout::new(bounds);
    hits.begin(page.body, state.list_scroll);
    if state.is_home() {
        dashboard::draw(frame, state, system_graphic);
        page.footer(
            frame,
            hits,
            &[
                Hint("Tab / ←→ 选择"),
                Key(Enter, "打开"),
                Key(Char('/'), "搜索"),
                Key(Char('?'), "帮助"),
                Key(Char('q'), "退出"),
            ],
        );
    } else {
        draw_body(frame, hits, &page, host, state);
    }
    if let Some((text, pick)) = &state.palette {
        search_popup(frame, hits, host, state, text, *pick);
    }
}
fn draw_body(frame: &mut Frame, hits: &mut Hits, page: &PageLayout, host: &Host, state: &State) {
    let body = page.body;
    let mut shortcuts = match &state.overlay {
        Overlay::Help => {
            frame.render_widget(Paragraph::new("按键帮助\n\n↑↓ 或 j/k 选择操作\nTab 进入顶栏，←→ 选择栏目\n/ 搜索操作；日志中筛选已读取的行\nEnter 打开；确认框默认取消，Tab 切换按钮\nEsc 返回，不取消已发出的探测\nq 退出控制台"),body);
            vec![Key(Esc, "返回")]
        }
        Overlay::Confirm(id, confirm) => {
            if state.route == Route::Home {
                dashboard::draw(frame, state, false);
            } else {
                route(frame, hits, body, host, state);
            }
            let target = id.module().map_or("主机", Module::name);
            let dialog = Dialog::open(
                frame,
                hits,
                &format!("{target} / {}", id.label()),
                62,
                if matches!(id, Apply(Mode::Clean(_))) {
                    12
                } else {
                    10
                },
                None,
            );
            let mut impact = id.impact().unwrap_or("").to_owned();
            if let Apply(Mode::Clean(choices)) = id {
                for command in choices.commands() {
                    impact.push('\n');
                    impact.push_str(&command);
                }
            } else if matches!(id, Apply(_)) && host.system.ends_with("-darwin") {
                impact.push_str(" 应用 Darwin 配置时也可能更新或清理 Homebrew 软件。");
            }
            row(
                frame,
                dialog.body,
                0,
                Line::styled(host.name.clone(), bold()),
            );
            frame.render_widget(
                Paragraph::new(impact).wrap(Wrap { trim: false }),
                after(dialog.body, 1),
            );
            if let Some(hint) = state.control_hint(*id) {
                row(frame, dialog.body, dialog.body.height - 1, hint);
            }
            dialog.buttons(frame, hits, id.label(), *confirm);
            return;
        }
        Overlay::Input => {
            row(frame, body, 0, Line::styled("Mihomo / 网络诊断", bold()));
            path(frame, after(body, 1), state);
            row(frame, body, 6, format!("TUN  › {}▏", state.interface));
            frame.render_widget(
                Paragraph::new("确认后经指定接口向 Google 发出一次 HTTPS 请求；留空不会发送。")
                    .wrap(Wrap { trim: false }),
                after(body, 7),
            );
            vec![Key(Enter, "发送探测"), Key(Esc, "取消")]
        }
        Overlay::Subscriptions(panel) => {
            route(frame, hits, body, host, state);
            services::subscriptions_popup(frame, hits, panel, state.privileged.as_ref());
            return;
        }
        Overlay::Reader(reader) if reader.origin.is_some() => {
            logs::reader(frame, hits, body, reader)
        }
        Overlay::Reader(reader) => {
            row(frame, body, 0, Line::styled(reader.title.clone(), bold()));
            row(
                frame,
                body,
                1,
                format!(
                    "阅读   筛选：{}{}",
                    reader.filter,
                    if reader.editing { "▏" } else { "" }
                ),
            );
            row(frame, body, 2, reader.notice.clone());
            let data = after(body, 3);
            let filtered = reader.matching();
            if filtered.is_empty() {
                row(
                    frame,
                    data,
                    0,
                    if !reader.filter.is_empty() {
                        "没有匹配行"
                    } else if reader.notice.is_empty() {
                        "暂无可见记录"
                    } else {
                        ""
                    },
                );
            } else if reader.wrap {
                let text = Paragraph::new(filtered.join("\n")).wrap(Wrap { trim: false });
                let start = hits.reader_start(reader, text.line_count(data.width), data.height);
                frame.render_widget(text.scroll((start.min(u16::MAX.into()) as u16, 0)), data);
            } else {
                let start = hits.reader_start(reader, filtered.len(), data.height);
                let end = (start + usize::from(data.height)).min(filtered.len());
                for (idx, line) in filtered[start..end].iter().enumerate() {
                    row(frame, data, idx as u16, clean(line));
                }
            }
            if reader.editing {
                vec![Key(Enter, "应用筛选"), Key(Esc, "结束输入")]
            } else {
                vec![Hint("↑↓ 翻阅"), Key(Char('/'), "筛选"), Key(Esc, "返回")]
            }
        }
        Overlay::None => {
            route(frame, hits, body, host, state);
            let notice = if state.note.is_empty()
                && state.route == Route::Module(Module::Mihomo, Tab::Overview)
            {
                match state.service_runs.get(&Module::Mihomo) {
                    Some(ServiceRun::Finished(_, Ok(text))) => text.clone(),
                    Some(ServiceRun::Finished(_, Err(reason))) => format!("× {reason}"),
                    _ => String::new(),
                }
            } else {
                state.note.clone()
            };
            row(frame, page.notice, 0, notice);
            if matches!(state.route, Route::Cleanup(_)) {
                vec![
                    Hint("↑↓ 选择"),
                    Key(Char(' '), "勾选"),
                    Key(Enter, "查看计划"),
                    Key(Esc, "返回"),
                ]
            } else if state.route == Route::Logs {
                vec![Hint("↑↓ 选择"), Key(Enter, "查看")]
            } else if state.route == Route::Module(Module::Mihomo, Tab::Overview) {
                vec![
                    Hint("↑↓ 选择"),
                    Key(Enter, "打开"),
                    Key(Char('r'), "刷新状态"),
                    Key(Esc, "返回"),
                ]
            } else {
                vec![
                    Hint("↑↓ 选择"),
                    Key(Enter, "打开"),
                    Key(Char('/'), "找操作"),
                    Key(Esc, "返回"),
                ]
            }
        }
    };
    if let Some((_, task)) = &state.privileged {
        shortcuts = vec![Hint(task.hint())];
    } else if state.checking_host() {
        shortcuts = vec![Hint("Ctrl+C 中断主机检查")];
    } else if let Some(job) = &state.job {
        shortcuts = if job.steps[job.index].interactive() {
            vec![Hint("按命令提示输入"), Hint("Ctrl+C 中断当前步骤")]
        } else {
            vec![Hint("更新进行中")]
        };
    } else if state.header_focus && state.nav_enabled() {
        shortcuts = vec![
            Hint("顶栏   ←→ 选择"),
            Key(Enter, "打开"),
            Key(KeyCode::Tab, "返回内容"),
        ];
    } else if state.nav_enabled() {
        shortcuts.push(Key(KeyCode::Tab, "顶栏"));
    }
    page.footer(frame, hits, &shortcuts);
}
