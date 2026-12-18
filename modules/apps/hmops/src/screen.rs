mod actions;
mod authorization;
mod badge;
mod dashboard;
mod display;
mod overview;
mod reader;
mod subscriptions;
mod theme;
mod update;
mod view;
use crate::ops::{failure, output, repo, Cleanup, Host, Mode, Step};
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
    rc::Rc,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use update::{CommandPane, Receipt, Worker};

use display::Display;
use subscriptions::Operation;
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
#[derive(PartialEq, Eq, Hash)]
enum ReaderQuery {
    Diff,
    Clean(Cleanup),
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
    Cleanup(Cleanup),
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
            Self::Maintenance | Self::Cleanup(_) | Self::Plan(_) => Target::Maintenance,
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
    error: Option<String>,
    query: Option<StatusQuery>,
    invalidated: bool,
    show_details: bool,
}
impl ServiceStatus {
    fn refresh(&mut self, module: Module) {
        self.query
            .get_or_insert_with(|| StatusQuery::start(move || module.status()));
    }
    fn after_operation(&mut self, module: Module) {
        self.invalidated = self.query.is_some();
        self.refresh(module);
    }
    fn poll(&mut self, module: Module) -> Option<Reply<Value>> {
        let result = self.query.as_ref()?.result()?;
        self.query = None;
        if std::mem::take(&mut self.invalidated) {
            self.refresh(module);
            return None;
        }
        Some(result)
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
    capacity_query: Option<Receiver<Reply<(u64, u8)>>>,
    reader_queries: HashMap<ReaderQuery, Rc<Receiver<Reply<String>>>>,
    services: HashMap<Module, ServiceStatus>,
    service_runs: HashMap<Module, ServiceRun>,
    compact: bool,
    controls_open: bool,
    interface: String,
    outlet: Outlet,
    privileged: Option<(Operation, authorization::Task)>,
    note: String,
    host_check: Option<HostCheck>,
    job: Option<UpdateJob>,
    report: Vec<Receipt>,
    report_mode: Option<Mode>,
    show_report: bool,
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
            Route::Module(module, Tab::Overview) => self.services.get(&module)?.query.as_ref(),
            _ => None,
        }
    }
    fn nav_enabled(&self) -> bool {
        self.job.is_none()
            && self.privileged.is_none()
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
            Route::Module(module @ (Module::Multica | Module::Magpie), _) => {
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
            Route::Cleanup(choices) => choices.options().map(ToggleClean).collect(),
            Route::Plan(mode) => {
                let mut items = match mode {
                    Mode::Clean(_) => vec![CleanDetails, Apply(mode)],
                    Mode::All => vec![Apply(mode), Diff],
                    _ => vec![Apply(mode), Diff, Plan(Mode::All)],
                };
                if !self.report.is_empty() {
                    if self.show_report {
                        items.insert(0, UpdateReport);
                    } else {
                        items.push(LastReport);
                    }
                }
                items
            }
            Route::Module(Module::Mihomo, Tab::Diagnostics) => vec![Probe, Logs(Module::Mihomo)],
            Route::Module(module, _) => {
                let mut items = actions::module_actions(module, self.mihomo_value());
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
        list.extend([Plan(Mode::All), Check, Clean]);
        for module in [Module::Mihomo, Module::Multica, Module::Magpie] {
            if list.contains(&Open(module)) {
                list.extend(actions::module_actions(module, self.mihomo_value()));
                if module == Module::Mihomo {
                    list.extend([Diagnose, Refresh, Probe]);
                }
            }
        }
        if !self.report.is_empty() {
            list.push(if self.show_report {
                UpdateReport
            } else {
                LastReport
            });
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
    fn mihomo_value(&self) -> &Value {
        self.services
            .get(&Module::Mihomo)
            .map_or(&Value::Null, |s| &s.value)
    }
    fn control_hint(&self, action: ActionId) -> Option<&'static str> {
        let Control(Module::Mihomo, _) = action else {
            return None;
        };
        let service = self.services.get(&Module::Mihomo)?;
        if service.query.is_some() {
            Some("等待状态刷新")
        } else if service.error.is_some() {
            Some("请先刷新状态")
        } else {
            None
        }
    }
    fn set_mihomo_status(&mut self, host: &Host, value: Value) {
        let detail = self.route == Route::Module(Module::Mihomo, Tab::Overview);
        let initial_detail = self.mihomo_value().is_null()
            && self.focus == 0
            && matches!(self.overlay, Overlay::None);
        let selected = (detail && !initial_detail)
            .then(|| self.items(host).get(self.focus).copied())
            .flatten();
        let selection = self
            .palette
            .as_ref()
            .and_then(|(text, pick)| self.search(host, text).get(*pick).copied());
        self.services.get_mut(&Module::Mihomo).unwrap().value = value;
        if let Some((text, old)) = self.palette.take() {
            let index = selection
                .and_then(|id| self.search(host, &text).iter().position(|item| *item == id))
                .unwrap_or(0);
            if old != index {
                self.palette_scroll = None;
            }
            self.palette = Some((text, index));
        }
        if !detail {
            return;
        }
        let items = self.items(host);
        self.focus = selected
            .and_then(|id| {
                items.iter().position(|item| *item == id).or_else(|| {
                    let Control(module, verb) = id else {
                        return None;
                    };
                    use actions::Verb::*;
                    let counterpart = match verb {
                        Start => Stop,
                        Stop => Start,
                        Enable => Disable,
                        Disable => Enable,
                        _ => {
                            return items
                                .iter()
                                .position(|item| matches!(item, Control(..) | ServiceControls))
                        }
                    };
                    items
                        .iter()
                        .position(|item| *item == Control(module, counterpart))
                })
            })
            .unwrap_or(0);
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
        if next == Route::Services {
            for (&module, service) in &mut self.services {
                service.refresh(module);
            }
        } else if let Some(module) = next.module() {
            if self.route.module() != Some(module) {
                self.services.entry(module).or_default().refresh(module);
            }
        }
        self.controls_open = false;
        self.capacity = None;
        self.show_report = false;
        if let Route::Plan(mode @ (Mode::Sync | Mode::Daily | Mode::All)) = next {
            self.show_report = self.report_mode == Some(mode);
            self.capacity_query
                .get_or_insert_with(|| spawn(store_space));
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
            self.note = "计划正在执行，请等待本步骤结束".into();
            return Ok(());
        }
        if action == Check && self.route != Route::Maintenance {
            self.go(Route::Maintenance);
        }
        if self.control_hint(action).is_some() {
            return Ok(());
        }
        if matches!(
            action,
            Control(..) | Status(_) | Engine | Health | UpdateSource | Subscriptions | Refresh
        ) {
            if let Some(module) = action.module() {
                let route = Route::Module(module, Tab::Overview);
                if self.route != route {
                    self.open_detail(route, host);
                }
            }
        }
        if self.compact && matches!(action, Control(Module::Mihomo, _)) {
            self.controls_open = true;
        }
        if matches!(
            action,
            Check | Status(_) | Engine | Health | Subscriptions | UpdateSource | Control(..)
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
            Subscriptions => self.start_privileged(Operation::Open),
            ServiceControls => self.controls_open = !self.controls_open,
            Clean => self.open_detail(Route::Cleanup(Cleanup::new(host, &[])?), host),
            ToggleClean(index) => {
                if let Route::Cleanup(choices) = &mut self.route {
                    choices.toggle(index);
                    self.note.clear();
                }
            }
            CleanDetails => {
                if let Route::Plan(Mode::Clean(choices)) = self.route {
                    let query = self
                        .reader_queries
                        .entry(ReaderQuery::Clean(choices))
                        .or_insert_with(|| Rc::new(spawn(move || Ok(choices.details()))));
                    let mut reader =
                        Reader::pending("清理空间 / 清理详情".into(), Rc::clone(query));
                    reader.wrap = true;
                    self.overlay = Overlay::Reader(reader);
                }
            }
            Plan(mode) => self.open_detail(Route::Plan(mode), host),
            Apply(mode) => {
                if self.route != Route::Plan(mode) {
                    self.open_detail(Route::Plan(mode), host);
                }
                if matches!(mode, Mode::Clean(_)) {
                    self.reader_queries
                        .retain(|key, _| !matches!(key, ReaderQuery::Clean(_)));
                }
                self.report.clear();
                self.report_mode = Some(mode);
                self.show_report = true;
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
                let query = self
                    .reader_queries
                    .entry(ReaderQuery::Diff)
                    .or_insert_with(|| Rc::new(spawn(lock_diff)));
                self.overlay = Overlay::Reader(Reader::pending(
                    "配置仓库 / 锁文件变更".into(),
                    Rc::clone(query),
                ));
            }
            UpdateReport | LastReport => {
                self.overlay = Overlay::Reader(Reader::text(
                    if matches!(self.report_mode, Some(Mode::Clean(_))) {
                        "清理空间 / 执行记录".into()
                    } else {
                        "主机更新 / 执行记录".into()
                    },
                    self.report
                        .iter()
                        .map(Receipt::text)
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                ))
            }
            Refresh => self
                .services
                .entry(Module::Mihomo)
                .or_default()
                .refresh(Module::Mihomo),
            Diagnose => self.open_detail(Route::Module(Module::Mihomo, Tab::Diagnostics), host),
            Probe => {
                if self.route != Route::Module(Module::Mihomo, Tab::Diagnostics) {
                    self.open_detail(Route::Module(Module::Mihomo, Tab::Diagnostics), host);
                }
                if !matches!(self.outlet, Outlet::Waiting(..)) {
                    if self.interface.is_empty() {
                        self.interface = self.mihomo_value()["tun_device"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned();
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
                        size.height,
                        dashboard::Layout::new(size.width, size.height).area.width,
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
                    && !actions::module_actions(Module::Mihomo, self.mihomo_value())
                        .contains(&action)
                {
                    self.note = "当前状态不支持此操作，请刷新后重试".into();
                    return Ok(());
                }
                if matches!(self.outlet, Outlet::Waiting(..)) {
                    self.note = "请等待当前出口探测完成".into();
                    return Ok(());
                }
                self.start_privileged(Operation::Detail(action));
            }
            Status(module) => {
                let service = self.services.entry(module).or_default();
                service.show_details = true;
                service.refresh(module);
            }
        }
        Ok(())
    }
    fn start_privileged(&mut self, mut operation: Operation) {
        let notice = if matches!(operation, Operation::Refresh) {
            "正在刷新列表…".into()
        } else {
            format!("{}中…", operation.title())
        };
        if let Overlay::Subscriptions(panel) = &mut self.overlay {
            if !matches!(operation, Operation::Refresh) {
                panel.receipt.clear();
            }
            panel.notice = notice;
        } else {
            self.note = notice;
        }
        let task = operation.start();
        self.privileged = Some((operation, task));
    }
    fn poll_privileged(&mut self, display: &mut Display) -> Reply<bool> {
        let Some((operation, task)) = &mut self.privileged else {
            return Ok(false);
        };
        let result = match task
            .poll(display, operation.title())
            .map_err(|e| e.to_string())?
        {
            authorization::Progress::Waiting => return Ok(false),
            authorization::Progress::Resumed => return Ok(true),
            authorization::Progress::NotStarted(reason) => {
                if let Overlay::Subscriptions(panel) = &mut self.overlay {
                    if matches!(operation, Operation::Refresh) {
                        panel.notice = reason;
                    } else {
                        panel.notice.clear();
                        panel.receipt = reason;
                    }
                } else {
                    self.note = reason;
                }
                self.privileged = None;
                return Ok(true);
            }
            authorization::Progress::Finished(result) => result,
        };
        let (operation, _) = self.privileged.take().unwrap();
        self.note.clear();
        self.services
            .entry(Module::Mihomo)
            .or_default()
            .after_operation(Module::Mihomo);
        match operation {
            Operation::Open | Operation::Refresh => {
                let rows = result.and_then(|bytes| {
                    serde_json::from_slice::<subscriptions::Panel>(&bytes)
                        .map_err(|_| "无法解析订阅列表，请检查控制器版本".into())
                });
                match (&mut self.overlay, rows) {
                    (Overlay::Subscriptions(panel), Ok(mut fresh)) => {
                        fresh.focus = panel
                            .subscriptions
                            .get(panel.focus)
                            .and_then(|old| {
                                fresh
                                    .subscriptions
                                    .iter()
                                    .position(|entry| entry.id == old.id)
                            })
                            .unwrap_or_else(|| {
                                panel.focus.min(fresh.subscriptions.len().saturating_sub(1))
                            });
                        fresh.receipt = std::mem::take(&mut panel.receipt);
                        *panel = fresh;
                    }
                    (Overlay::Subscriptions(panel), Err(reason)) => {
                        panel.stale = true;
                        panel.notice = format!("列表未刷新：{reason}");
                    }
                    (_, Ok(panel)) => self.overlay = Overlay::Subscriptions(panel),
                    (_, Err(reason)) => self.note = reason,
                }
            }
            Operation::Detail(action) => {
                let receipt = result.and_then(|bytes| operation.message(&bytes));
                self.service_runs
                    .insert(Module::Mihomo, ServiceRun::Finished(action, receipt));
                self.outlet = Outlet::Idle;
                self.interface.clear();
            }
            _ => match result.and_then(|bytes| operation.message(&bytes)) {
                Ok(notice) => {
                    if let Overlay::Subscriptions(panel) = &mut self.overlay {
                        panel.receipt = notice;
                        panel.stale = true;
                    }
                    self.start_privileged(Operation::Refresh);
                }
                Err(reason) => {
                    if let Overlay::Subscriptions(panel) = &mut self.overlay {
                        panel.stale = true;
                        panel.receipt = format!("{}失败：{reason}", operation.title());
                        panel.notice = "按 r 刷新列表。".into();
                    }
                }
            },
        }
        Ok(true)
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
                    self.services
                        .entry(module)
                        .or_default()
                        .after_operation(module);
                    dirty = true;
                }
            }
        }
        let mut mihomo = None;
        for (&module, service) in &mut self.services {
            if let Some(result) = service.poll(module) {
                match result {
                    Ok(value) => {
                        service.error = None;
                        if module == Module::Mihomo {
                            mihomo = Some(value);
                        } else {
                            service.value = value;
                        }
                    }
                    Err(reason) => service.error = Some(reason),
                }
                dirty = true;
            }
        }
        if let Some(value) = mihomo {
            self.set_mihomo_status(host, value);
        }
        if let Some(result) = self.capacity_query.as_ref().and_then(poll) {
            self.capacity_query = None;
            if matches!(self.route, Route::Plan(_)) {
                self.capacity = result.ok();
                dirty = true;
            }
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
        // 阅读器（包括被日志页暂时覆盖的阅读器）优先接收结果，关闭后只复用进行中的查询。
        self.reader_queries
            .retain(|_, query| Rc::strong_count(query) > 1 || poll(query).is_none());
        if let Some(job) = &mut self.job {
            let elapsed = job.started.elapsed().as_secs();
            dirty |= job.elapsed != elapsed;
            job.elapsed = elapsed;
            let step = job.steps[job.index];
            let output = view::plan_output(size, job.steps.len());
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
                    CommandPane::start(cmd, step.interactive(), output.height, output.width)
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
                let cleaning = matches!(self.report_mode, Some(Mode::Clean(_)));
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
                    self.note = if cleaning {
                        "清理已停止"
                    } else {
                        "更新已停止，工作区未自动回滚"
                    }
                    .into();
                } else if job.index == job.steps.len() {
                    self.job = None;
                    self.note = if cleaning {
                        "清理完成"
                    } else {
                        "更新完成"
                    }
                    .into();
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
fn lock_diff() -> Reply<String> {
    let out = Command::new("git")
        .current_dir(repo()?)
        .args([
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--color=never",
            "HEAD",
            "--",
            "flake.lock",
        ])
        .output()
        .map_err(|err| err.to_string())?;
    if !out.status.success() {
        return Err("无法读取 flake.lock 差异，请检查仓库。".into());
    }
    let text = String::from_utf8_lossy(&out.stdout)
        .lines()
        .take(4000)
        .map(clean)
        .collect::<Vec<_>>()
        .join("\n");
    Ok(if text.is_empty() {
        "没有锁文件变更".into()
    } else {
        text
    })
}
fn store_space() -> Reply<(u64, u8)> {
    let data = output("df", &["-Pk", "/nix/store"])?;
    let mut fields = data.lines().last().unwrap_or_default().split_whitespace();
    let available = fields
        .nth(3)
        .and_then(|s| s.parse().ok())
        .ok_or("容量未知")?;
    let used = fields
        .next()
        .and_then(|s| s.strip_suffix('%')?.parse().ok())
        .ok_or("使用率未知")?;
    Ok((available, used))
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
                    if state.control_hint(action).is_some() {
                        state.palette = Some((text, pick));
                        return Ok(true);
                    }
                    if let Logs(module) = action {
                        state.open_logs(module);
                        return Ok(true);
                    }
                    state.header_focus = false;
                    state.overlay = Overlay::None;
                    if action.section() == dashboard::Target::Maintenance
                        && state.route.section() != action.section()
                        && !matches!(action, Plan(_))
                    {
                        state.go(Route::Maintenance);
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
        state.note = "计划进行中；退出界面不能取消系统操作".into();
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
            match panel.key(code) {
                subscriptions::Effect::Close => state.overlay = Overlay::None,
                subscriptions::Effect::Run(operation) => state.start_privileged(operation),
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
                KeyCode::Char('y') if state.control_hint(selected).is_some() => {}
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
                Route::Plan(Mode::Clean(choices)) => Route::Cleanup(choices),
                Route::Cleanup(_) | Route::Plan(_) => Route::Maintenance,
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
            state
                .services
                .entry(Module::Mihomo)
                .or_default()
                .refresh(Module::Mihomo);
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
        KeyCode::Char(' ') if matches!(state.route, Route::Cleanup(_)) => {
            if let Some(&id) = items.get(state.focus) {
                state.dispatch(id, host, display, false)?;
            }
        }
        KeyCode::Enter
            if state.route == Route::Module(Module::Mihomo, Tab::Overview)
                && state.mihomo_value().is_null()
                && state.content_query().is_some() => {}
        KeyCode::Enter => {
            if let Route::Cleanup(choices) = state.route {
                if choices.is_empty() {
                    state.note = "请先选择清理项目".into();
                } else {
                    state.go(Route::Plan(Mode::Clean(choices)));
                }
            } else if let Some(id) = items.get(state.focus) {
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

pub fn run(host: &Host, motion: Option<&str>, cleanup: Option<Cleanup>) -> Reply<()> {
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
        capacity_query: None,
        reader_queries: HashMap::new(),
        services: host
            .service_modules()
            .map(|module| (module, ServiceStatus::default()))
            .collect(),
        service_runs: Default::default(),
        compact: width < 104,
        controls_open: false,
        interface: String::new(),
        outlet: Outlet::Idle,
        privileged: None,
        note: String::new(),
        host_check: None,
        job: None,
        report: vec![],
        report_mode: None,
        show_report: false,
        motion: motion
            .unwrap_or(if env::var_os("SSH_CONNECTION").is_some() {
                "reduced"
            } else {
                "full"
            })
            .into(),
        opened: Instant::now(),
    };
    if let Some(choices) = cleanup {
        state.go(Route::Cleanup(choices));
    }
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
        dirty |= state.poll_privileged(&mut display)?;
        let pane_input = state.job.as_ref().is_some_and(|job| {
            job.steps[job.index].interactive() && matches!(job.worker, Some(Worker::Command(_)))
        });
        display.mouse(!pane_input).map_err(|e| e.to_string())?;
        let url_input = matches!(&state.overlay, Overlay::Subscriptions(panel) if matches!(panel.mode, subscriptions::Mode::Url { .. }));
        display.paste(url_input).map_err(|e| e.to_string())?;
        if state.compact != (size.width < 104) {
            let selected = state.items(host).get(state.focus).copied();
            state.compact = size.width < 104;
            if state.route == Route::Module(Module::Mihomo, Tab::Overview) {
                state.controls_open = matches!(selected, Some(Control(..)));
                let items = state.items(host);
                state.focus = selected
                    .and_then(|id| items.iter().position(|item| *item == id))
                    .or_else(|| items.iter().position(|item| matches!(item, Control(..))))
                    .unwrap_or(0);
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
        if let Some((_, task)) = &mut state.privileged {
            if matches!(input, Event::Key(k) if k.kind == KeyEventKind::Press
                && k.code == KeyCode::Char('c') && k.modifiers.contains(KeyModifiers::CONTROL))
            {
                task.interrupt().map_err(|e| e.to_string())?;
                dirty = true;
            }
            if !matches!(input, Event::Resize(..)) {
                continue;
            }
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
                        if state.palette.is_none()
                            && matches!(state.route, Route::Cleanup(_))
                            && matches!(state.overlay, Overlay::None)
                        {
                            Some(KeyCode::Char(' '))
                        } else {
                            Some(KeyCode::Enter)
                        }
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
