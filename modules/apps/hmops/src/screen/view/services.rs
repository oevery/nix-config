use super::*;
use actions::Verb;

fn columns(area: Rect, at: u16) -> (Rect, Rect) {
    let width = at.min(area.width);
    (
        Rect { width, ..area },
        Rect {
            x: area.x + width,
            width: area.width - width,
            ..area
        },
    )
}

pub(super) fn list(
    frame: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    items: &[ActionId],
    state: &State,
) {
    SelectableList::new(area, state.focus).rows(hits, items.len(), |index, rect| {
        let (names, rest) = columns(rect, 16);
        let (states, details) = columns(rest, 12);
        let Open(module) = items[index] else { return };
        let active = state.content_focused() && state.focus == index;
        let style = if active {
            theme::brand()
        } else {
            Style::default()
        };
        let description = match module {
            Module::Mihomo => "代理服务、配置订阅与日志",
            Module::Multica => "本机任务执行器与日志",
            Module::Magpie => "网关状态、健康检查与管理入口",
        };
        let status = module_state(module, state);
        let status = match state.services.get(&module) {
            Some(s) if s.error.is_some() && s.value.is_null() => "读取失败".into(),
            Some(s) if s.error.is_some() => format!("{status} · 旧"),
            _ => status.into(),
        };
        let line = 0;
        list_item(frame, names, index, module.name(), state);
        row(frame, states, line, Line::styled(status, style));
        row(frame, details, line, Line::styled(description, style));
    });
}

fn module_state(module: Module, state: &State) -> &'static str {
    let Some(data) = state
        .services
        .get(&module)
        .map(|s| &s.value)
        .filter(|value| !value.is_null())
    else {
        return "—";
    };
    if module == Module::Mihomo {
        return service_state(data);
    }
    if data["LoadState"] != "loaded" {
        return "未知";
    }
    match data["ActiveState"].as_str() {
        Some("active") if data["SubState"] == "running" => "运行中",
        Some("active") => "已激活",
        Some("inactive") => "已停止",
        Some("failed") => "失败",
        Some("activating") => "启动中",
        Some("deactivating") => "停止中",
        _ => "未知",
    }
}

pub(super) fn detail(
    frame: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    module: Module,
    labels: &[String],
    state: &State,
) {
    row(
        frame,
        area,
        0,
        Line::styled(format!("{} / 服务管理", module.name()), bold()),
    );
    let service = state.services.get(&module);
    let refreshing = match service {
        Some(s) if s.query.is_some() => {
            if s.value.is_null() {
                " · 读取中"
            } else {
                " · 刷新中"
            }
        }
        Some(s) if s.error.is_some() && !s.value.is_null() => " · 上次读取",
        _ => "",
    };
    row(
        frame,
        area,
        1,
        format!("服务状态  {}{refreshing}", module_state(module, state)),
    );
    if let Some(reason) = service.and_then(|s| s.error.as_deref()) {
        row(
            frame,
            area,
            2,
            format!("状态查询失败：{reason}；可重新查询"),
        );
    } else if let Some(service) = service.filter(|s| s.show_details && !s.value.is_null()) {
        let value = &service.value;
        let details = ["LoadState", "ActiveState", "SubState"]
            .map(|key| format!("{key}={}", value[key].as_str().unwrap_or("—")))
            .join("  ");
        row(frame, area, 2, details);
    }
    let actions = after(area, 3);
    SelectableList::new(actions, state.focus).labels(frame, hits, labels, state.content_focused());
    let receipt = after(actions, labels.len() as u16 + 1);
    match state.service_runs.get(&module) {
        Some(ServiceRun::Running(action, _)) => {
            dashboard::section(frame, receipt, &format!("{} · 执行中", action.label()));
        }
        Some(ServiceRun::Finished(action, result)) => {
            let (status, text) = match result {
                Ok(text) => ("已完成", text),
                Err(reason) => ("失败", reason),
            };
            dashboard::section(frame, receipt, &format!("{} · {status}", action.label()));
            output_preview(frame, hits, after(receipt, 1), text);
        }
        None => {}
    }
}
fn service_state(status: &Value) -> &'static str {
    match status["state"].as_str() {
        Some("running") => "运行中",
        Some("stopped") => "已停止",
        Some("starting") => "启动中",
        Some("stopping") => "停止中",
        Some("not-installed") => "未安装",
        Some("failed") => "运行失败",
        _ => "未知",
    }
}

pub(super) fn overview(
    frame: &mut Frame,
    hits: &mut Hits,
    area: Rect,
    items: &[ActionId],
    state: &State,
) {
    row(frame, area, 0, Line::styled("服务 / Mihomo", bold()));
    let service = &state.services[&Module::Mihomo];
    let status = &service.value;
    if let Some(query) = &service.query {
        loading(
            frame,
            after(area, 1),
            query,
            !status.is_null(),
            "服务状态",
            state.motion == "full",
        );
        if status.is_null() {
            return;
        }
    }
    let running = service_state(status);
    let boot = flag(status, "autostart", "已开启", "已关闭");
    let source = match (status["active_id"].as_u64(), status["source_set"].as_bool()) {
        (Some(id), _) => format!("#{id}"),
        (None, Some(true)) => "旧来源待迁移".into(),
        (None, Some(false)) => "未选择".into(),
        _ if status["state"].is_string() => "需授权查看".into(),
        _ => "未知".into(),
    };
    let config = match status["config"].as_str() {
        Some("installed") => "已安装",
        Some("placeholder") => "占位配置",
        Some("private") => "受保护",
        Some("missing") => "缺失",
        _ => "未知",
    };
    let body = after(area, 2);
    let actions = if state.compact {
        dashboard::section(frame, body, "◎ 运行状态");
        row(
            frame,
            body,
            1,
            format!("服务      {running}    开机自启  {boot}"),
        );
        row(
            frame,
            body,
            2,
            format!("配置文件  {config}    当前订阅  {source}"),
        );
        after(body, 4)
    } else {
        let (facts, actions) = columns(body, (body.width - 4) / 2 + 4);
        let facts = Rect {
            width: facts.width - 4,
            ..facts
        };
        dashboard::section(frame, facts, "◎ 运行状态");
        for (index, (name, value)) in [
            ("服务", running),
            ("开机自启", boot),
            ("配置文件", config),
            ("当前订阅", source.as_str()),
        ]
        .iter()
        .enumerate()
        {
            let (labels, values) = columns(facts, 12);
            row(frame, labels, index as u16 + 1, *name);
            row(frame, values, index as u16 + 1, (*value).to_owned());
        }
        actions
    };
    dashboard::section(frame, actions, "◇ 常用操作");
    let mut line = 1;
    for (index, action) in items.iter().enumerate() {
        if index == 3 && !state.compact {
            line += 1;
            dashboard::section(frame, after(actions, line), "⚙ 服务控制");
            line += 1;
        }
        let (name, note) = match action {
            Logs(_) => ("查看日志", "最近记录与后续输出"),
            UpdateSource => ("更新当前配置", "刷新当前订阅并应用"),
            Subscriptions => ("管理订阅", "添加、编辑、切换或移除订阅"),
            Control(_, Verb::Reload) => ("重载配置", "通知内核重读配置"),
            ServiceControls => (
                "服务控制",
                if state.controls_open {
                    "收起控制项"
                } else {
                    "展开控制项"
                },
            ),
            Control(_, Verb::Restart) => ("重启服务", "重新启动代理进程"),
            Control(_, Verb::Stop) => ("停止服务", "中断当前代理连接"),
            Control(_, Verb::Start) => ("启动服务", "运行代理进程"),
            Control(_, Verb::Enable) => ("开启自启", "不改变本次运行状态"),
            Control(_, Verb::Disable) => ("关闭自启", "不改变本次运行状态"),
            _ => continue,
        };
        let active = state.content_focused() && state.focus == index;
        let (labels, notes) = columns(actions, 17);
        let waiting = state.control_hint(*action);
        if waiting.is_none() {
            hits.item(actions, line, index);
        }
        item(frame, labels, line, name, active);
        row(
            frame,
            notes,
            line,
            Line::styled(
                waiting.unwrap_or(note),
                if active {
                    theme::brand()
                } else {
                    Style::default()
                },
            ),
        );
        line += 1;
    }
    if let Some(reason) = service.error.as_ref().filter(|_| service.query.is_none()) {
        row(
            frame,
            area,
            1,
            format!(
                "状态查询失败：{reason}；{}按 r 重试",
                if status.is_null() {
                    ""
                } else {
                    "显示上次读取结果，"
                }
            ),
        );
    }
}

fn subscription_name_row(frame: &mut Frame, area: Rect, label: &'static str, name: Line<'_>) {
    let label = Line::raw(label);
    let (caption, field) = columns(area, label.width() as u16 + 2);
    frame.render_widget(label, caption);
    if name.width() > usize::from(field.width) {
        let (marker, tail) = columns(field, 1);
        frame.render_widget(Line::raw("…"), marker);
        frame.render_widget(name.right_aligned(), tail);
    } else {
        frame.render_widget(name, field);
    }
}

pub(super) fn subscriptions_popup(
    frame: &mut Frame,
    hits: &mut Hits,
    panel: &subscriptions::Panel,
    task: Option<&(Operation, authorization::Task)>,
) {
    use subscriptions::Mode;
    let dialog = Dialog::open(frame, hits, "管理订阅", 72, 15, panel.scroll);
    let inner = dialog.body;
    let (message, hint) = match &panel.mode {
        Mode::List => {
            let labels: Vec<_> = panel
                .subscriptions
                .iter()
                .map(|entry| {
                    format!(
                        "#{}  {}{}{}",
                        entry.id,
                        if Some(entry.id) == panel.active_id {
                            "当前  "
                        } else {
                            "      "
                        },
                        clean(&entry.name),
                        match task.map(|(op, _)| op) {
                            Some(Operation::Use(id)) if *id == entry.id => " · 应用中",
                            Some(Operation::Remove(id)) if *id == entry.id => " · 移除中",
                            Some(Operation::Edit { id, .. }) if *id == entry.id => " · 保存中",
                            _ => "",
                        }
                    )
                })
                .collect();
            if labels.is_empty() {
                row(frame, inner, 0, "没有可显示的订阅");
            } else {
                SelectableList::new(
                    Rect {
                        height: inner.height - 3,
                        ..inner
                    },
                    panel.focus,
                )
                .labels(frame, hits, &labels, true);
            }
            (
                panel.notice.clone(),
                if let Some((_, task)) = task {
                    vec![Hint(task.hint())]
                } else if panel.stale {
                    vec![Key(Char('r'), "刷新"), Key(Esc, "返回")]
                } else {
                    vec![
                        Hint("↑↓ 选择"),
                        Key(Enter, "应用"),
                        Key(Char('a'), "添加"),
                        Key(Char('e'), "编辑"),
                        Key(Char('d'), "移除"),
                        Key(Char('r'), "刷新"),
                        Key(Esc, "返回"),
                    ]
                },
            )
        }
        Mode::Name { id, name } => {
            subscription_name_row(frame, inner, "订阅名称", Line::raw(format!("{name}▏")));
            (
                if id.is_some() {
                    "可修改名称或直接继续。下一步可更换地址。"
                } else {
                    "下一步输入隐藏的 HTTPS 地址；添加只登记，不下载或切换。"
                }
                .into(),
                vec![Key(Enter, "继续"), Key(Esc, "取消")],
            )
        }
        Mode::Url { id, name, value } => {
            let label = if id.is_some() {
                "编辑订阅"
            } else {
                "添加订阅"
            };
            subscription_name_row(frame, inner, label, Line::raw(name.as_str()));
            row(
                frame,
                inner,
                2,
                format!(
                    "HTTPS 地址  {}▏",
                    "•".repeat(value.chars().take(32).count())
                ),
            );
            (
                if !panel.notice.is_empty() {
                    panel.notice.clone()
                } else if id.is_some() {
                    "留空保留原地址。保存后不会下载或应用配置。".into()
                } else {
                    "可粘贴完整链接。添加后保留当前订阅。".into()
                },
                vec![
                    Key(Enter, if id.is_some() { "保存" } else { "添加" }),
                    Key(Esc, "取消"),
                ],
            )
        }
        Mode::Confirm {
            remove,
            id,
            confirm,
        } => {
            row(
                frame,
                inner,
                0,
                format!(
                    "{} #{id}「{}」？",
                    if *remove { "移除" } else { "应用" },
                    panel
                        .subscriptions
                        .iter()
                        .find(|entry| entry.id == *id)
                        .map(|entry| clean(&entry.name))
                        .unwrap_or_default()
                ),
            );
            dialog.buttons(
                frame,
                hits,
                if *remove {
                    "移除订阅"
                } else {
                    "应用订阅"
                },
                *confirm,
            );
            (
                (if *remove {
                    "只移除这条非当前订阅。"
                } else {
                    "下载并校验后应用；配置改变且服务运行时将重启。"
                })
                .into(),
                vec![],
            )
        }
    };
    let notice = Rect {
        height: 2,
        ..after(inner, inner.height - 3)
    };
    if matches!(panel.mode, Mode::List) && !panel.receipt.is_empty() && !message.is_empty() {
        row(frame, notice, 0, message);
        row(frame, notice, 1, panel.receipt.clone());
    } else {
        let message = if matches!(panel.mode, Mode::List) && message.is_empty() {
            &panel.receipt
        } else {
            &message
        };
        frame.render_widget(
            Paragraph::new(message.as_str()).wrap(Wrap { trim: false }),
            notice,
        );
    }
    shortcut_row(frame, hits, dialog.footer, &hint);
}
