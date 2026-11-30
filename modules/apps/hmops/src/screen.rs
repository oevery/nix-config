mod actions;
mod badge;
mod dashboard;
mod display;
mod overview;
mod reader;
mod subscriptions;
mod theme;
mod update;
mod view;
use crate::ops::{command, failure, output, repo, Host, Mode, Step};
use actions::{ActionId, ActionId::*, Module, Tab};
use crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton, MouseEventKind,
    },
    execute,
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, Terminal};
use reader::Reader;
use serde_json::Value;
use std::{
    collections::HashMap,
    env, fs,
    io::{self, IsTerminal, Write},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use update::{CommandPane, Receipt, Worker};

use display::Display;
type Reply<T> = Result<T, String>;
fn spawn<T: Send + 'static>(
    work: impl FnOnce() -> Reply<T> + Send + 'static,
) -> Receiver<Reply<T>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx
}
fn poll<T>(rx: &Receiver<Reply<T>>) -> Option<Reply<T>> {
    match rx.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Empty) => None,
        Err(TryRecvError::Disconnected) => Some(Err("后台任务已中断".into())),
    }
}
struct StatusQuery {
    started: Instant,
    reply: Receiver<Reply<Value>>,
}
impl StatusQuery {
    fn start(work: impl FnOnce() -> Reply<Value> + Send + 'static) -> Self {
        Self {
            started: Instant::now(),
            reply: spawn(work),
        }
    }
    fn phase(&self, full: bool) -> Option<usize> {
        let ms = self.started.elapsed().as_millis();
        (ms >= 200).then_some(if full { (ms / 100 % 8) as usize } else { 0 })
    }
    fn result(&self) -> Option<Reply<Value>> {
        poll(&self.reply)
    }
}
fn leave() -> io::Result<()> {
    terminal::disable_raw_mode()?;
    execute!(
        io::stdout(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        crossterm::cursor::Show
    )
}
struct Restore;
impl Drop for Restore {
    fn drop(&mut self) {
        let _ = leave();
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Route {
    Home,
    Maintenance,
    Services,
    Logs,
    Module(Module, Tab),
    Plan(Mode),
}
impl Route {
    fn is_list(self) -> bool {
        matches!(self, Self::Maintenance | Self::Services | Self::Logs)
    }
    fn section(self) -> dashboard::Target {
        use dashboard::Target;
        match self {
            Self::Home => Target::Overview,
            Self::Maintenance | Self::Plan(_) => Target::Maintenance,
            Self::Services | Self::Module(..) => Target::Services,
            Self::Logs => Target::Logs,
        }
    }
    fn module(self) -> Option<Module> {
        if let Self::Module(module, _) = self {
            Some(module)
        } else {
            None
        }
    }
}
enum Outlet {
    Idle,
    Waiting(String, Receiver<Reply<()>>),
    Receipt(String, Reply<()>),
}
enum Overlay {
    None,
    Help,
    Confirm(ActionId, bool),
    Input,
    Reader(Reader),
    Subscriptions(subscriptions::Panel),
}
struct LogOrigin {
    module: Module,
    breadcrumb: String,
    previous: Overlay,
    resume_follow: bool,
    header_focus: bool,
    target: dashboard::Target,
}
struct UpdateJob {
    steps: Vec<Step>,
    index: usize,
    worker: Option<Worker>,
    started: Instant,
    elapsed: u64,
}
enum ServiceRun {
    Running(ActionId, Receiver<Reply<String>>),
    Finished(ActionId, Reply<String>),
}
enum HostCheck {
    Running(CommandPane),
    Finished(Reply<()>, String),
}
#[derive(Default)]
struct ServiceStatus {
    value: Value,
    query: Option<StatusQuery>,
    requested: bool,
    show_details: bool,
}
impl ServiceStatus {
    fn poll(&mut self, module: Module) -> Option<Value> {
        let result = self.query.as_ref().and_then(StatusQuery::result);
        if result.is_some() {
            self.query = None;
        }
        if self.requested && self.query.is_none() {
            self.requested = false;
            self.query = Some(StatusQuery::start(move || module.status()));
            // A newer request supersedes a read started before the operation.
            return None;
        }
        result.map(|result| result.unwrap_or_else(|reason| serde_json::json!({"error": reason})))
    }
}
struct State {
    route: Route,
    focus: usize,
    list_scroll: Option<usize>,
    palette_scroll: Option<usize>,
    home_focus: usize,
    list_origin: Option<ActionId>,
    transition: Option<(Transition, Instant)>,
    overlay: Overlay,
    machine: String,
    system: String,
    overview: overview::Overview,
    home_target: dashboard::Target,
    header_focus: bool,
    palette: Option<(String, usize)>,
    capacity: Option<(u64, u8)>,
    status: Value,
    query: Option<StatusQuery>,
    status_error: String,
    services: HashMap<Module, ServiceStatus>,
    service_runs: HashMap<Module, ServiceRun>,
    compact: bool,
    controls_open: bool,
    interface: String,
    hinted: Option<String>,
    outlet: Outlet,
    note: String,
    host_check: Option<HostCheck>,
    job: Option<UpdateJob>,
    report: Vec<Receipt>,
    report_mode: Option<Mode>,
    motion: String,
    opened: Instant,
}
impl State {
    fn is_home(&self) -> bool {
        self.route == Route::Home && matches!(self.overlay, Overlay::None)
    }
    fn has_changes(&self) -> bool {
        self.overview
            .identity
            .as_ref()
            .is_some_and(|info| info.changes.is_some())
    }
    fn content_query(&self) -> Option<&StatusQuery> {
        match self.route {
            Route::Services => self
                .services
                .values()
                .filter_map(|s| s.query.as_ref())
                .min_by_key(|q| q.started),
            Route::Module(Module::Mihomo, Tab::Overview) => self.query.as_ref(),
            _ => None,
        }
    }
    fn nav_enabled(&self) -> bool {
        self.job.is_none()
            && !self.checking_host()
            && self.palette.is_none()
            && !matches!(
                self.overlay,
                Overlay::Confirm(..) | Overlay::Input | Overlay::Help | Overlay::Subscriptions(_)
            )
    }
    fn content_focused(&self) -> bool {
        !self.header_focus && self.palette.is_none() && matches!(self.overlay, Overlay::None)
    }
    fn checking_host(&self) -> bool {
        matches!(self.host_check, Some(HostCheck::Running(_)))
    }
    fn open_logs(&mut self, module: Module) {
        let mut previous = std::mem::replace(&mut self.overlay, Overlay::None);
        let (breadcrumb, resume_follow) = match &mut previous {
            Overlay::Reader(reader) => (
                format!("{} / {}", reader.title, module.name()),
                reader.stop(),
            ),
            _ => {
                let mut path = self.route.section().label().to_owned();
                match self.route {
                    Route::Plan(mode) => path.push_str(&format!(" / {}", Plan(mode).index_label())),
                    Route::Module(owner, tab) => {
                        path.push_str(&format!(" / {}", owner.name()));
                        if tab == Tab::Diagnostics {
                            path.push_str(" / 网络诊断");
                        }
                    }
                    _ => {}
                }
                if self.route.module() != Some(module) {
                    path.push_str(&format!(" / {}", module.name()));
                }
                (path, false)
            }
        };
        self.overlay = Overlay::Reader(Reader::logs(LogOrigin {
            module,
            breadcrumb,
            previous,
            resume_follow,
            header_focus: self.header_focus,
            target: self.home_target,
        }));
        self.header_focus = false;
    }
    fn close_reader(&mut self) {
        if let Overlay::Reader(mut reader) = std::mem::replace(&mut self.overlay, Overlay::None) {
            reader.stop();
            if let Some(origin) = reader.origin.take() {
                self.header_focus = origin.header_focus;
                self.home_target = origin.target;
                self.overlay = origin.previous;
                if origin.resume_follow {
                    if let Overlay::Reader(previous) = &mut self.overlay {
                        previous.connect();
                    }
                }
            }
            if self.route.is_list() && self.content_focused() {
                self.animate(Transition::ReturnRow);
            }
        }
    }
    fn open_output(&mut self, host: &Host) {
        let (action, section, text) = match self.route {
            Route::Maintenance => {
                let Some(HostCheck::Finished(_, text)) = &self.host_check else {
                    return;
                };
                (Check, "维护", text.as_str())
            }
            Route::Module(module, _) => {
                let Some(ServiceRun::Finished(action, result)) = self.service_runs.get(&module)
                else {
                    return;
                };
                (
                    *action,
                    module.name(),
                    result.as_deref().unwrap_or_else(|reason| reason),
                )
            }
            _ => return,
        };
        if text.is_empty() {
            return;
        }
        let mut reader = Reader::text(
            format!("{section} / {} / 输出", action.label()),
            text.into(),
        );
        reader.wrap = true;
        self.focus = self
            .items(host)
            .iter()
            .position(|id| *id == action)
            .unwrap_or(self.focus);
        self.header_focus = false;
        self.home_target = self.route.section();
        self.overlay = Overlay::Reader(reader);
    }
    fn activate_nav(&mut self, target: dashboard::Target) {
        use dashboard::Target;
        if target == Target::Search {
            self.palette_scroll = None;
            self.palette = Some((String::new(), 0));
            return;
        }
        self.header_focus = false;
        self.home_target = target;
        match target {
            Target::Overview => {
                self.overlay = Overlay::None;
                self.go(Route::Home)
            }
            Target::Changes => {
                if let Some(changes) = self
                    .overview
                    .identity
                    .as_ref()
                    .and_then(|info| info.changes.clone())
                {
                    self.overlay =
                        Overlay::Reader(Reader::text("配置仓库 / 工作区改动".into(), changes));
                }
            }
            Target::Maintenance | Target::Services | Target::Logs => {
                self.overlay = Overlay::None;
                self.go(match target {
                    Target::Maintenance => Route::Maintenance,
                    Target::Services => Route::Services,
                    _ => Route::Logs,
                });
            }
            Target::Search => unreachable!(),
        }
    }
    fn items(&self, host: &Host) -> Vec<ActionId> {
        match self.route {
            Route::Home => actions::home(host),
            Route::Maintenance | Route::Services | Route::Logs => self
                .search(host, "")
                .into_iter()
                .filter(|id| self.route.section().accepts(*id))
                .collect(),
            Route::Plan(mode) => {
                let mut items = vec![Apply(mode), Diff];
                if mode != Mode::All {
                    items.push(Plan(Mode::All));
                }
                if !self.report.is_empty() {
                    items.insert(0, UpdateReport);
                }
                items
            }
            Route::Module(Module::Mihomo, Tab::Diagnostics) => vec![Probe, Logs(Module::Mihomo)],
            Route::Module(module, _) => {
                let mut items = actions::module_actions(module, &self.status);
                if module == Module::Mihomo && self.compact {
                    if let Some(index) = items.iter().position(|item| matches!(item, Control(..))) {
                        if !self.controls_open {
                            items.truncate(index);
                        }
                        items.insert(index, ServiceControls);
                    }
                }
                items
            }
        }
    }
    fn search(&self, host: &Host, text: &str) -> Vec<ActionId> {
        let mut list = actions::home(host);
        list.extend([Plan(Mode::All), Check]);
        for module in [Module::Mihomo, Module::Multica, Module::Magpie] {
            if list.contains(&Open(module)) {
                list.extend(actions::module_actions(module, &self.status));
                if module == Module::Mihomo {
                    list.extend([Diagnose, Refresh, Probe]);
                }
            }
        }
        if !self.report.is_empty() {
            list.push(UpdateReport);
        }
        let text = text.to_lowercase();
        list.retain(|item| {
            format!(
                "{} {} {} {}",
                item.section().label(),
                item.module().map_or("主机", Module::name),
                item.label(),
                item.index_label()
            )
            .to_lowercase()
            .contains(&text)
        });
        if let Some(module) = self.route.module() {
            list.sort_by_key(|a| a.module() != Some(module));
        }
        list
    }
    fn refresh(&mut self) {
        self.status_error.clear();
        self.query = Some(StatusQuery::start(|| {
            let data = output("mihomoctl", &["status", "--json"])
                .map_err(|err| format!("{err}；请确认使用配套新版 mihomoctl"))?;
            let parsed: Value =
                serde_json::from_str(&data).map_err(|_| "控制器未返回 JSON 状态")?;
            if !parsed["state"].is_string() {
                return Err("控制器状态格式不兼容，请使用配套新版 mihomoctl".into());
            }
            Ok(parsed)
        }));
    }
    fn set_mihomo_status(&mut self, host: &Host, value: Value) {
        let Some((text, pick)) = self.palette.take() else {
            self.status = value;
            return;
        };
        let selected = self.search(host, &text).get(pick).copied();
        self.status = value;
        let next = selected
            .and_then(|id| self.search(host, &text).iter().position(|item| *item == id))
            .unwrap_or(0);
        if next != pick {
            self.palette_scroll = None;
        }
        self.palette = Some((text, next));
    }
    fn go(&mut self, next: Route) {
        if next.is_list() || self.route.section() != next.section() {
            self.list_origin = None;
        }
        if self.route.section() != next.section() {
            self.animate(Transition::Section(self.route.section()));
        }
        if self.route == Route::Home {
            self.home_focus = self.focus;
        }
        if next.module() == Some(Module::Mihomo) && self.route.module() != Some(Module::Mihomo) {
            self.status = Value::Null;
            self.hinted = None;
            self.refresh();
        }
        if next == Route::Services {
            for service in self.services.values_mut() {
                service.requested = true;
            }
            self.query = None;
            self.status = Value::Null;
        }
        if let Some(module @ (Module::Multica | Module::Magpie)) = next.module() {
            self.services.entry(module).or_default().requested = true;
        }
        self.controls_open = false;
        if matches!(next, Route::Plan(_)) {
            self.capacity = store_space();
        }
        self.route = next;
        self.list_scroll = None;
        self.home_target = next.section();
        self.header_focus = false;
        if next == Route::Home {
            self.overview.refresh()
        }
        self.focus = if next == Route::Home {
            self.home_focus
        } else {
            0
        };
        self.note.clear();
        self.opened = Instant::now();
    }
    fn open_detail(&mut self, next: Route, host: &Host) {
        if self.route.is_list() && self.route.section() == next.section() {
            self.list_origin = self.items(host).get(self.focus).copied();
        }
        self.go(next);
    }
    fn animate(&mut self, effect: Transition) {
        self.transition = (self.motion == "full").then(|| (effect, Instant::now()));
    }
    fn dispatch(
        &mut self,
        action: ActionId,
        host: &Host,
        display: &mut Display,
        confirmed: bool,
    ) -> Reply<()> {
        if self.job.is_some() {
            self.note = "更新正在执行，请等待本步骤结束".into();
            return Ok(());
        }
        if action == Check && self.route != Route::Maintenance {
            self.go(Route::Maintenance);
        }
        if matches!(
            action,
            Check | Status(_) | Engine | Health | Control(Module::Magpie | Module::Multica, _)
        ) {
            self.focus = self
                .items(host)
                .iter()
                .position(|id| *id == action)
                .unwrap_or(self.focus);
            self.list_scroll = None;
            self.note.clear();
        }
        if matches!(
            action,
            Engine | Health | Control(Module::Magpie | Module::Multica, _)
        ) && matches!(
            action
                .module()
                .and_then(|module| self.service_runs.get(&module)),
            Some(ServiceRun::Running(..))
        ) {
            return Ok(());
        }
        if !confirmed && action.impact().is_some() {
            self.overlay = Overlay::Confirm(action, false);
            return Ok(());
        }
        match action {
            Open(module) => self.open_detail(Route::Module(module, Tab::Overview), host),
            Subscriptions => {
                match display
                    .authorize("读取订阅列表", subscriptions::Panel::load)
                    .map_err(|e| e.to_string())?
                {
                    Ok(panel) => self.overlay = Overlay::Subscriptions(panel),
                    Err(reason) => self.note = reason,
                }
                self.refresh();
            }
            ServiceControls => self.controls_open = !self.controls_open,
            Plan(mode) => self.open_detail(Route::Plan(mode), host),
            Apply(mode) => {
                if self.route != Route::Plan(mode) {
                    self.open_detail(Route::Plan(mode), host);
                }
                self.report.clear();
                self.report_mode = Some(mode);
                self.note.clear();
                self.focus = 0;
                self.job = Some(UpdateJob {
                    steps: host.steps(mode),
                    index: 0,
                    worker: None,
                    started: Instant::now(),
                    elapsed: 0,
                });
            }
            Logs(module) => self.open_logs(module),
            Diff => {
                let path = repo()?;
                let data = Command::new("git")
                    .current_dir(path)
                    .args([
                        "diff",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--color=never",
                        "HEAD",
                        "--",
                        "flake.lock",
                    ])
                    .output();
                let text = match data {
                    Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
                        .lines()
                        .take(4000)
                        .map(clean)
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => "无法读取 flake.lock 差异，请检查仓库。".into(),
                };
                self.overlay = Overlay::Reader(Reader::text(
                    "配置仓库 / 锁文件变更".into(),
                    if text.is_empty() {
                        "没有锁文件变更".into()
                    } else {
                        text
                    },
                ));
            }
            UpdateReport => {
                self.overlay = Overlay::Reader(Reader::text(
                    "主机更新 / 执行记录".into(),
                    self.report
                        .iter()
                        .map(Receipt::text)
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                ))
            }
            Refresh => {
                if self.route.module() != Some(Module::Mihomo) {
                    self.open_detail(Route::Module(Module::Mihomo, Tab::Overview), host);
                } else {
                    self.refresh();
                }
            }
            Diagnose => self.open_detail(Route::Module(Module::Mihomo, Tab::Diagnostics), host),
            Probe => {
                if self.route != Route::Module(Module::Mihomo, Tab::Diagnostics) {
                    self.open_detail(Route::Module(Module::Mihomo, Tab::Diagnostics), host);
                }
                if !matches!(self.outlet, Outlet::Waiting(..)) {
                    if self.interface.is_empty() {
                        self.interface = self.hinted.clone().unwrap_or_default();
                    }
                    self.overlay = Overlay::Input;
                }
            }
            Engine | Health | Control(Module::Multica | Module::Magpie, _) => {
                let module = action.module().expect("service action has a module");
                self.service_runs.insert(
                    module,
                    ServiceRun::Running(action, spawn(move || service_command(action))),
                );
            }
            Check => {
                let size = display.ui.size().map_err(|e| e.to_string())?;
                let mut cmd = Command::new("hc");
                cmd.stdin(Stdio::null());
                self.host_check = Some(
                    match CommandPane::start(
                        cmd,
                        false,
                        size.height.max(1),
                        dashboard::Layout::new(size.width, size.height)
                            .area
                            .width
                            .max(1),
                    ) {
                        Ok(pane) => HostCheck::Running(pane),
                        Err(err) => {
                            HostCheck::Finished(Err(format!("无法启动 hc：{err}")), String::new())
                        }
                    },
                );
            }
            UpdateSource | Control(Module::Mihomo, _) => {
                if matches!(action, Control(Module::Mihomo, _))
                    && !actions::module_actions(Module::Mihomo, &self.status).contains(&action)
                {
                    self.note = "当前状态不支持此操作，请刷新后重试".into();
                    return Ok(());
                }
                if matches!(self.outlet, Outlet::Waiting(..)) {
                    self.note = "请等待当前出口探测完成".into();
                    return Ok(());
                }
                self.note = display
                    .authorize(action.label(), || run_privileged(action))
                    .map_err(|e| e.to_string())?
                    .unwrap_or_else(|reason| format!("× {reason}"));
                self.outlet = Outlet::Idle;
                self.interface.clear();
                self.hinted = None;
                self.status = Value::Null;
                self.refresh();
            }
            Status(module) => {
                let service = self.services.entry(module).or_default();
                service.show_details = true;
                // Publish a completed read; share one that's still in flight.
                if let Some(value) = service.poll(module) {
                    service.value = value;
                }
                if service.query.is_none() {
                    service.requested = true;
                }
            }
            Entry => self.note = "默认网关：127.0.0.1:63430；自定义监听以本机服务配置为准。".into(),
        }
        Ok(())
    }
    fn tick(&mut self, host: &Host, size: ratatui::layout::Size) -> Reply<bool> {
        let mut dirty = false;
        if let Some(HostCheck::Running(pane)) = &mut self.host_check {
            if let Some(result) = pane
                .poll(false, &mut dirty)
                .unwrap_or_else(|err| Some(Err(err.to_string())))
            {
                self.host_check = Some(HostCheck::Finished(result, pane.transcript()));
                dirty = true;
            }
        }
        for (&module, run) in &mut self.service_runs {
            if let ServiceRun::Running(action, rx) = run {
                if let Some(result) = poll(rx) {
                    *run = ServiceRun::Finished(*action, result);
                    self.services.entry(module).or_default().requested = true;
                    dirty = true;
                }
            }
        }
        let mut mihomo = None;
        for (&module, service) in &mut self.services {
            if let Some(value) = service.poll(module) {
                if module == Module::Mihomo && self.route == Route::Services {
                    mihomo = Some(value.clone());
                }
                service.value = value;
                dirty = true;
            }
        }
        if let Some(value) = mihomo {
            self.set_mihomo_status(host, value);
        }
        if let Some(result) = self.query.as_ref().and_then(StatusQuery::result) {
            let initial_detail = self.route == Route::Module(Module::Mihomo, Tab::Overview)
                && self.status.is_null()
                && self.focus == 0
                && matches!(self.overlay, Overlay::None);
            let selected = (!initial_detail)
                .then(|| self.items(host).get(self.focus).copied())
                .flatten();
            self.query = None;
            let status = match result {
                Ok(value) => {
                    self.hinted = value["tun_device"].as_str().map(str::to_owned);
                    value
                }
                Err(reason) => {
                    self.hinted = None;
                    self.status_error = reason;
                    Value::Null
                }
            };
            self.set_mihomo_status(host, status);
            self.focus = selected
                .and_then(|id| self.items(host).iter().position(|item| *item == id))
                .unwrap_or(0);
            dirty = true;
        }
        if let Outlet::Waiting(name, rx) = &self.outlet {
            if let Some(result) = poll(rx) {
                self.outlet = Outlet::Receipt(name.clone(), result);
                dirty = true;
            }
        }
        if let Overlay::Reader(reader) = &mut self.overlay {
            dirty |= reader.poll();
        }
        if let Some(job) = &mut self.job {
            let elapsed = job.started.elapsed().as_secs();
            dirty |= job.elapsed != elapsed;
            job.elapsed = elapsed;
            let step = job.steps[job.index];
            let output = view::plan_output(size, job.steps.len());
            let (rows, cols) = (output.height.max(1), output.width.max(1));
            let result = match &mut job.worker {
                Some(Worker::Check(rx)) => poll(rx),
                Some(Worker::Command(pane)) => pane
                    .poll(step.interactive(), &mut dirty)
                    .unwrap_or_else(|err| Some(Err(err.to_string()))),
                None if step.preflight() => {
                    job.worker = Some(Worker::Check(spawn(move || step.execute(false, true))));
                    None
                }
                None => match step.command(step.interactive()).and_then(|cmd| {
                    CommandPane::start(cmd, step.interactive(), rows, cols)
                        .map_err(|err| format!("无法启动{}：{err}", step.label))
                }) {
                    Ok(pane) => {
                        job.worker = Some(Worker::Command(pane));
                        dirty = true;
                        None
                    }
                    Err(reason) => Some(Err(reason)),
                },
            };
            if let Some(result) = result {
                let output = match job.worker.take() {
                    Some(Worker::Command(mut pane)) => pane.transcript(),
                    _ => String::new(),
                };
                let failed = result.is_err();
                self.report.push(Receipt {
                    label: step.label,
                    output,
                    result: Some(result.map_err(|reason| failure(&job.steps, job.index, reason))),
                });
                job.index += 1;
                job.started = Instant::now();
                job.elapsed = 0;
                if failed {
                    for step in &job.steps[job.index..] {
                        self.report.push(Receipt {
                            label: step.label,
                            result: None,
                            output: String::new(),
                        });
                    }
                    self.job = None;
                    self.focus = 0;
                    self.note = "更新已停止，工作区未自动回滚".into();
                } else if job.index == job.steps.len() {
                    self.job = None;
                    self.note = "更新完成".into();
                }
                dirty = true;
            }
        }
        Ok(dirty)
    }
}
fn clean(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_control()).collect()
}
fn store_space() -> Option<(u64, u8)> {
    let data = output("df", &["-Pk", "/nix/store"]).ok()?;
    let mut fields = data.lines().last()?.split_whitespace();
    let available = fields.nth(3)?.parse().ok()?;
    let used = fields.next()?.strip_suffix('%')?.parse().ok()?;
    Some((available, used))
}
fn probe(interface: String) -> Receiver<Reply<()>> {
    spawn(move || {
        let out = Command::new("mihomoctl")
            .args(["probe", &interface])
            .stdin(Stdio::null())
            .output()
            .map_err(|err| format!("无法启动 mihomoctl：{err}"))?;
        if out.status.success() {
            return Ok(());
        }
        Err(
            match String::from_utf8_lossy(&out.stderr)
                .trim()
                .strip_prefix("mihomoctl: ")
            {
                Some(
                    reason @ ("指定接口不存在，未执行出口验证。"
                    | "指定接口不是 TUN，未执行出口验证。"
                    | "指定 TUN 接口未取得预期 HTTPS 204 回执。"),
                ) => reason.into(),
                _ => format!("未取得回执（{}），请检查接口与服务。", out.status),
            },
        )
    })
}
fn service_command(action: ActionId) -> Reply<String> {
    let (program, args): (_, &[&str]) = match action {
        Control(module, verb) => ("systemctl", &["--user", verb.command(), module.unit()]),
        Engine => ("omp", &["--version"]),
        Health => ("magpie", &["healthcheck"]),
        _ => unreachable!("not a user service command"),
    };
    let output = Command::new(program)
        .args(args)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("{program}：{err}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let (first, second) = if output.status.success() {
        (stdout, stderr)
    } else {
        (stderr, stdout)
    };
    let text = first
        .lines()
        .chain(second.lines())
        .map(clean)
        .collect::<Vec<_>>()
        .join("\n");
    if output.status.success() {
        Ok(text)
    } else {
        Err(format!("{text}\n{program}（{}）", output.status)
            .trim_start()
            .to_owned())
    }
}
fn run_privileged(action: ActionId) -> Reply<String> {
    match action {
        UpdateSource => subscriptions::apply_message(&["config", "update", "--json"]),
        Control(Module::Mihomo, verb) => {
            command("mihomoctl", &[verb.command()])?;
            Ok(if matches!(verb, actions::Verb::Reload) {
                "已发送重载请求，实际加载结果请查看日志"
            } else {
                "操作完成"
            }
            .into())
        }
        _ => Err("非前台操作".into()),
    }
}

fn shift(focus: usize, delta: isize, len: usize) -> usize {
    (focus as isize + delta).rem_euclid(len.max(1) as isize) as usize
}
fn key(
    state: &mut State,
    host: &Host,
    display: &mut Display,
    hits: &view::Hits,
    code: KeyCode,
) -> Reply<bool> {
    if let Some((mut text, mut pick)) = state.palette.take() {
        state.palette_scroll = None;
        let found = state.search(host, &text);
        match code {
            KeyCode::Esc => return Ok(true),
            KeyCode::Up => pick = shift(pick, -1, found.len()),
            KeyCode::Down => pick = shift(pick, 1, found.len()),
            KeyCode::Enter => {
                if let Some(&action) = found.get(pick) {
                    if let Logs(module) = action {
                        state.open_logs(module);
                        return Ok(true);
                    }
                    state.header_focus = false;
                    state.overlay = Overlay::None;
                    match action.section() {
                        dashboard::Target::Maintenance
                            if state.route.section() != action.section()
                                && !matches!(action, Plan(_)) =>
                        {
                            state.go(Route::Maintenance)
                        }
                        dashboard::Target::Services if state.route.module() != action.module() => {
                            if let Some(module) = action.module() {
                                state.open_detail(Route::Module(module, Tab::Overview), host);
                            }
                        }
                        _ => {}
                    }
                    state.dispatch(action, host, display, false)?;
                    return Ok(true);
                }
            }
            KeyCode::Backspace => {
                text.pop();
                pick = 0;
            }
            KeyCode::Char(ch) if !ch.is_control() && text.len() < 160 => {
                text.push(ch);
                pick = 0;
            }
            _ => {}
        }
        state.palette = Some((text, pick));
        return Ok(true);
    }
    if state.job.is_some() {
        state.note = "更新进行中；退出界面不能取消系统操作".into();
        return Ok(true);
    }
    if !state.is_home() && state.nav_enabled() {
        if matches!(code, KeyCode::Tab | KeyCode::BackTab) {
            state.header_focus = !state.header_focus;
            if state.header_focus {
                state.home_target = state.route.section()
            }
            return Ok(true);
        }
        if state.header_focus {
            match code {
                KeyCode::Esc => state.header_focus = false,
                KeyCode::Left | KeyCode::Right => {
                    state.home_target = state
                        .home_target
                        .step(if code == KeyCode::Left { -1 } else { 1 }, false)
                }
                KeyCode::Enter => state.activate_nav(state.home_target),
                KeyCode::Char('/') => state.activate_nav(dashboard::Target::Search),
                _ => {}
            }
            return Ok(true);
        }
    }
    match &mut state.overlay {
        Overlay::Subscriptions(panel) => {
            match panel.key(code, display)? {
                subscriptions::Effect::Close => state.overlay = Overlay::None,
                subscriptions::Effect::Changed => {
                    state.refresh();
                }
                subscriptions::Effect::Stay => {}
            }
            return Ok(true);
        }
        Overlay::Help => {
            state.overlay = Overlay::None;
            return Ok(true);
        }
        Overlay::Confirm(action, focus) => {
            let selected = *action;
            match view::confirmation_key(focus, code) {
                KeyCode::Esc | KeyCode::Char('n') => state.overlay = Overlay::None,
                KeyCode::Char('y') => {
                    state.overlay = Overlay::None;
                    state.dispatch(selected, host, display, true)?;
                }
                _ => {}
            }
            return Ok(true);
        }
        Overlay::Input => {
            match code {
                KeyCode::Esc => state.overlay = Overlay::None,
                KeyCode::Backspace => {
                    state.interface.pop();
                }
                KeyCode::Enter if !state.interface.is_empty() => {
                    state.outlet =
                        Outlet::Waiting(state.interface.clone(), probe(state.interface.clone()));
                    state.overlay = Overlay::None;
                }
                KeyCode::Char(ch)
                    if state.interface.len() < 32
                        && (ch.is_ascii_alphanumeric() || "_.-".contains(ch)) =>
                {
                    state.interface.push(ch)
                }
                _ => {}
            }
            return Ok(true);
        }
        Overlay::Reader(reader) => {
            if reader.editing {
                match code {
                    KeyCode::Esc | KeyCode::Enter => reader.editing = false,
                    KeyCode::Backspace => {
                        reader.filter.pop();
                    }
                    KeyCode::Char(ch) if !ch.is_control() && reader.filter.len() < 160 => {
                        reader.filter.push(ch)
                    }
                    _ => {}
                }
                reader.offset = 0;
            } else {
                match code {
                    KeyCode::Char('l') if reader.kernel.is_some() => {
                        reader.stop();
                        reader.kernel = reader.kernel.map(|kernel| !kernel);
                        reader.lines.clear();
                        reader.offset = 0;
                        reader.paused = false;
                        reader.connect();
                    }
                    KeyCode::Esc | KeyCode::Char('q') => state.close_reader(),
                    KeyCode::Char('/') => reader.editing = true,
                    KeyCode::Char(' ')
                        if reader.live() || (reader.origin.is_some() && reader.paused) =>
                    {
                        reader.paused = !reader.paused;
                        if !reader.paused {
                            reader.offset = 0;
                        }
                    }
                    KeyCode::Up => reader.scroll_to(hits.moved(-1), hits.max_scroll),
                    KeyCode::Down => reader.scroll_to(hits.moved(1), hits.max_scroll),
                    KeyCode::PageUp => reader.scroll_to(hits.moved(-10), hits.max_scroll),
                    KeyCode::PageDown => reader.scroll_to(hits.moved(10), hits.max_scroll),
                    _ => {}
                }
            }
            return Ok(true);
        }
        Overlay::None => {}
    }
    let items = state.items(host);
    state.focus = state.focus.min(items.len().saturating_sub(1));
    match code {
        KeyCode::Char('q') => return Ok(false),
        KeyCode::Esc if state.is_home() && state.header_focus => {
            state.header_focus = false;
            state.home_target = state.route.section();
        }
        KeyCode::Esc if state.route == Route::Home => return Ok(false),
        KeyCode::Esc => {
            let parent = match state.route {
                Route::Plan(_) => Route::Maintenance,
                Route::Module(Module::Mihomo, Tab::Diagnostics) => {
                    Route::Module(Module::Mihomo, Tab::Overview)
                }
                Route::Module(..) => Route::Services,
                _ => Route::Home,
            };
            let origin = parent.is_list().then(|| state.list_origin.take()).flatten();
            state.go(parent);
            if let Some(index) = origin.and_then(|origin| {
                state
                    .items(host)
                    .iter()
                    .position(|action| *action == origin)
            }) {
                state.focus = index;
                state.animate(Transition::ReturnRow);
            }
        }
        KeyCode::Char('/') => state.activate_nav(dashboard::Target::Search),
        KeyCode::Char('?') => state.overlay = Overlay::Help,
        KeyCode::Char('o') => state.open_output(host),
        KeyCode::Char('r') if state.route == Route::Module(Module::Mihomo, Tab::Overview) => {
            if state.query.is_none() {
                state.refresh();
            }
        }
        KeyCode::Tab if state.is_home() && !state.header_focus => {
            state.header_focus = true;
            state.home_target = state.route.section();
        }
        KeyCode::Tab
        | KeyCode::BackTab
        | KeyCode::Right
        | KeyCode::Left
        | KeyCode::Down
        | KeyCode::Up
        | KeyCode::Char('j' | 'k')
            if state.is_home() =>
        {
            state.header_focus = true;
            let backwards = matches!(
                code,
                KeyCode::BackTab | KeyCode::Left | KeyCode::Up | KeyCode::Char('k')
            );
            state.home_target = state
                .home_target
                .step(if backwards { -1 } else { 1 }, state.has_changes());
        }
        KeyCode::Enter if state.is_home() => state.activate_nav(state.home_target),
        KeyCode::Up | KeyCode::Char('k') => {
            state.list_scroll = None;
            state.focus = shift(state.focus, -1, items.len());
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.list_scroll = None;
            state.focus = shift(state.focus, 1, items.len());
        }
        KeyCode::Enter
            if state.route == Route::Module(Module::Mihomo, Tab::Overview)
                && state.status.is_null()
                && state.query.is_some() => {}
        KeyCode::Enter => {
            if let Some(id) = items.get(state.focus) {
                state.dispatch(*id, host, display, false)?;
            }
        }
        _ => {}
    }
    Ok(true)
}

#[derive(Clone, Copy)]
enum Transition {
    Startup,
    ReducedStartup,
    Section(dashboard::Target),
    ReturnRow,
}
impl Transition {
    fn progress(self, start: Instant) -> f64 {
        let seconds = match self {
            Self::Startup => 0.90,
            Self::ReducedStartup => 0.16,
            Self::Section(_) => 0.20,
            Self::ReturnRow => 0.24,
        };
        start.elapsed().as_secs_f64() / seconds
    }
}

pub fn run(host: &Host, motion: Option<&str>) -> Reply<()> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("TUI 需要交互终端，请用 status --json".into());
    }
    let (width, height) = terminal::size().map_err(|e| e.to_string())?;
    if !view::fits(width, height) {
        return Err(format!("当前终端 {width}×{height}，控制台至少需要 80×24"));
    }
    let system = if host.system.ends_with("-darwin") {
        "macOS".into()
    } else {
        fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|data| {
                data.lines().find_map(|line| {
                    line.strip_prefix("NAME=")
                        .map(|name| clean(name.trim_matches('"')))
                })
            })
            .unwrap_or_else(|| "Linux".into())
    };
    let mut state = State {
        route: Route::Home,
        focus: 0,
        list_scroll: None,
        palette_scroll: None,
        home_focus: 0,
        list_origin: None,
        transition: None,
        overlay: Overlay::None,
        machine: sysinfo::System::host_name()
            .map(|name| clean(&name))
            .unwrap_or_else(|| host.name.clone()),
        system,
        overview: overview::Overview::new(),
        home_target: dashboard::Target::Overview,
        header_focus: false,
        palette: None,
        capacity: None,
        status: Value::Null,
        query: None,
        status_error: String::new(),
        services: host
            .service_modules()
            .map(|module| (module, ServiceStatus::default()))
            .collect(),
        service_runs: Default::default(),
        compact: width < 104,
        controls_open: false,
        interface: String::new(),
        hinted: None,
        outlet: Outlet::Idle,
        note: String::new(),
        host_check: None,
        job: None,
        report: vec![],
        report_mode: None,
        motion: motion
            .unwrap_or(if env::var_os("SSH_CONNECTION").is_some() {
                "reduced"
            } else {
                "full"
            })
            .into(),
        opened: Instant::now(),
    };
    let _restore = Restore;
    let mut display = Display::open(&state.system).map_err(|e| e.to_string())?;
    let full_motion = state.motion == "full";
    state.transition = match state.motion.as_str() {
        "full" => Some(Transition::Startup),
        "reduced" => Some(Transition::ReducedStartup),
        _ => None,
    }
    .map(|effect| (effect, Instant::now()));
    let mut hits = view::Hits::default();
    let mut drawn_size: Option<ratatui::layout::Rect> = None;
    let mut loading_frame = None;
    let mut dirty = true;
    while !display.interrupted() {
        let size = display.ui.size().map_err(|e| e.to_string())?;
        dirty |=
            drawn_size.is_none_or(|rect| rect.width != size.width || rect.height != size.height);
        dirty |= state.tick(host, size)?;
        let pane_input = state.job.as_ref().is_some_and(|job| {
            job.steps[job.index].interactive() && matches!(job.worker, Some(Worker::Command(_)))
        });
        display.mouse(!pane_input).map_err(|e| e.to_string())?;
        let url_input = matches!(&state.overlay, Overlay::Subscriptions(panel) if matches!(panel.mode, subscriptions::Mode::Url { .. }));
        display.paste(url_input).map_err(|e| e.to_string())?;
        if state.compact != (size.width < 104) {
            state.compact = size.width < 104;
            state.controls_open = false;
            if state.route == Route::Module(Module::Mihomo, Tab::Overview) && state.focus >= 3 {
                state.focus = 0;
            }
            dirty = true;
        }
        let homepage = state.is_home() && view::fits(size.width, size.height);
        if homepage {
            dirty |= state.overview.tick();
            if !state.has_changes() && state.home_target == dashboard::Target::Changes {
                state.home_target = dashboard::Target::Search;
            }
        }
        let active = state
            .transition
            .map(|(effect, start)| (effect, effect.progress(start)))
            .filter(|(_, progress)| {
                *progress < 1.
                    && view::fits(size.width, size.height)
                    && state.palette.is_none()
                    && matches!(state.overlay, Overlay::None)
            });
        if active.is_none() && state.transition.take().is_some() {
            dirty = true;
        }
        let loading = state
            .content_query()
            .filter(|_| matches!(state.overlay, Overlay::None) && state.palette.is_none())
            .and_then(|query| query.phase(full_motion));
        dirty |= loading != loading_frame;
        loading_frame = loading;
        let animation = active.is_some()
            || (matches!(state.route, Route::Module(Module::Mihomo, Tab::Diagnostics))
                && full_motion
                && matches!(state.overlay, Overlay::None)
                && (state.opened.elapsed() < Duration::from_millis(520)
                    || matches!(state.outlet, Outlet::Waiting(..))));
        if dirty || animation {
            let rect = display.ui.size().map_err(|e| e.to_string())?;
            let layout = dashboard::Layout::new(rect.width, rect.height);
            let brand = display.badge.visible_candidate(
                view::fits(rect.width, rect.height)
                    && state.palette.is_none()
                    && !matches!(
                        state.overlay,
                        Overlay::Confirm(..) | Overlay::Subscriptions(_)
                    )
                    && !matches!(
                        active,
                        Some((Transition::Startup | Transition::ReducedStartup, _))
                    ),
            );
            let system = brand && homepage;
            display
                .ui
                .draw(|frame| {
                    let slide = match active {
                        Some((Transition::Section(from), p)) => Some((from, p)),
                        _ => None,
                    };
                    drawn_size = Some(frame.area());
                    view::draw(frame, host, &state, &mut hits, brand, system, slide);
                    if view::fits(frame.area().width, frame.area().height) {
                        match active {
                            Some((Transition::Startup, p)) => dashboard::arrival(frame, p),
                            Some((Transition::ReducedStartup, p)) => {
                                let height = frame.area().height;
                                let first = (p * f64::from(height)).ceil() as u16;
                                let width = frame.area().width;
                                frame.render_widget(
                                    ratatui::widgets::Clear,
                                    ratatui::layout::Rect::new(0, first, width, height - first),
                                );
                            }
                            _ => {}
                        }
                    }
                })
                .map_err(|e| e.to_string())?;
            display
                .badge
                .sync([
                    system.then(|| layout.graphic_badge()),
                    brand.then(|| layout.wordmark()),
                ])
                .map_err(|err| err.to_string())?;
            dirty = false;
        }
        if pane_input {
            continue;
        }
        if !event::poll(Duration::from_millis(if animation {
            30
        } else if state.job.is_some() || state.checking_host() {
            40
        } else if loading.is_some() && full_motion {
            100
        } else {
            180
        }))
        .map_err(|e| e.to_string())?
        {
            continue;
        }
        let input = event::read().map_err(|e| e.to_string())?;
        if display.badge.consume_reply(&input) {
            dirty = true;
            continue;
        }
        match input {
            Event::Resize(..) => {
                dirty = true;
                continue;
            }
            Event::Paste(text) if view::fits(size.width, size.height) => {
                if let Overlay::Subscriptions(panel) = &mut state.overlay {
                    dirty |= panel.paste(&text);
                }
            }
            Event::Mouse(click)
                if view::fits(size.width, size.height)
                    && state.job.is_none()
                    && !state.checking_host() =>
            {
                let current = display.ui.size().map_err(|e| e.to_string())?;
                if !drawn_size.is_some_and(|rect| {
                    rect.width == current.width && rect.height == current.height
                }) {
                    dirty = true;
                    continue;
                }
                let hit = hits.at(click.column, click.row);
                if click.kind == MouseEventKind::Down(MouseButton::Left) {
                    state.transition = None;
                }
                let code = match (click.kind, hit) {
                    (MouseEventKind::Down(MouseButton::Left), Some(view::Hit::Item(index))) => {
                        if let Some((_, pick)) = &mut state.palette {
                            *pick = index;
                        } else if let Overlay::Subscriptions(panel) = &mut state.overlay {
                            panel.focus = index;
                        } else {
                            state.focus = index;
                            state.header_focus = false;
                        }
                        Some(KeyCode::Enter)
                    }
                    (
                        MouseEventKind::Down(MouseButton::Left),
                        Some(view::Hit::Key(KeyCode::Char('o'))),
                    ) => {
                        state.open_output(host);
                        None
                    }
                    (MouseEventKind::Down(MouseButton::Left), Some(view::Hit::Key(code))) => {
                        Some(code)
                    }
                    (MouseEventKind::ScrollUp | MouseEventKind::ScrollDown, _) => {
                        let delta = if click.kind == MouseEventKind::ScrollUp {
                            -3
                        } else {
                            3
                        };
                        let Some(start) = hits.wheel(click.column, click.row, delta) else {
                            continue;
                        };
                        if state.palette.is_some() {
                            state.palette_scroll = Some(start);
                        } else {
                            match &mut state.overlay {
                                Overlay::Reader(reader) => reader.scroll_to(start, hits.max_scroll),
                                Overlay::Subscriptions(panel) => panel.scroll = Some(start),
                                Overlay::None => state.list_scroll = Some(start),
                                _ => continue,
                            }
                        }
                        None
                    }
                    (MouseEventKind::Down(MouseButton::Left), None) if state.nav_enabled() => {
                        if let Some(target) = dashboard::Layout::new(current.width, current.height)
                            .hit(click.column, click.row, homepage && state.has_changes())
                        {
                            state.activate_nav(target);
                        }
                        None
                    }
                    _ => continue,
                };
                if let Some(code) = code {
                    if !key(&mut state, host, &mut display, &hits, code)? {
                        break;
                    }
                }
                dirty = true;
            }
            Event::Key(pressed) => {
                if pressed.kind != KeyEventKind::Press {
                    continue;
                }
                if let Some(HostCheck::Running(pane)) = &mut state.host_check {
                    if pressed.code == KeyCode::Char('c')
                        && pressed.modifiers.contains(KeyModifiers::CONTROL)
                    {
                        if let Err(err) = pane.interrupt() {
                            state.note = format!("中断失败：{err}");
                            dirty = true;
                        }
                    }
                    continue;
                }
                if state.job.is_some() {
                    continue;
                }
                if matches!(state.overlay, Overlay::Subscriptions(_))
                    && !KeyModifiers::SHIFT.contains(pressed.modifiers)
                {
                    continue;
                }
                state.transition = None;
                dirty = true;
                let size = display.ui.size().map_err(|e| e.to_string())?;
                if !view::fits(size.width, size.height) {
                    if pressed.code == KeyCode::Char('q') {
                        break;
                    }
                    continue;
                }
                if !key(&mut state, host, &mut display, &hits, pressed.code)? {
                    break;
                }
            }
            _ => {}
        }
    }
    Ok(())
}
