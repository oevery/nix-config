use super::*;
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Entry {
    pub id: u64,
    pub name: String,
}
#[derive(Deserialize)]
pub(super) struct Panel {
    pub active_id: Option<u64>,
    pub subscriptions: Vec<Entry>,
    #[serde(skip)]
    pub focus: usize,
    #[serde(skip)]
    pub scroll: Option<usize>,
    #[serde(skip)]
    pub mode: Mode,
    #[serde(skip)]
    pub notice: String,
    #[serde(skip)]
    pub receipt: String,
    #[serde(skip)]
    pub stale: bool,
}
#[derive(Default)]
pub(super) enum Mode {
    #[default]
    List,
    Name {
        id: Option<u64>,
        name: String,
    },
    Url {
        id: Option<u64>,
        name: String,
        value: String,
    },
    Confirm {
        confirm: bool,
        remove: bool,
        id: u64,
    },
}
pub(super) enum Effect {
    Stay,
    Close,
    Run(Operation),
}

pub(super) enum Operation {
    Open,
    Refresh,
    Add(String, String),
    Edit {
        id: u64,
        name: Option<String>,
        url: Option<String>,
    },
    Use(u64),
    Remove(u64),
    Detail(ActionId),
}
impl Operation {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Open => "读取订阅列表",
            Self::Refresh => "刷新订阅列表",
            Self::Add(..) => "添加订阅",
            Self::Edit { .. } => "编辑订阅",
            Self::Use(_) => "应用订阅",
            Self::Remove(_) => "移除订阅",
            Self::Detail(action) => action.label(),
        }
    }
    pub fn start(&mut self) -> authorization::Task {
        let id;
        let rename;
        let mut edit_args;
        let mut input = None;
        let args: &[&str] = match self {
            Self::Open | Self::Refresh => &["subscription", "list", "--json"],
            Self::Add(name, url) => {
                input = Some(std::mem::take(url));
                &["subscription", "add", "--stdin", "--", name]
            }
            Self::Edit {
                id: value,
                name,
                url,
            } => {
                id = value.to_string();
                edit_args = vec!["subscription", "edit", "--id", &id];
                if let Some(name) = name {
                    rename = format!("--name={name}");
                    edit_args.push(&rename);
                }
                input = url.take();
                if input.is_some() {
                    edit_args.push("--stdin");
                }
                &edit_args
            }
            Self::Use(value) => {
                id = value.to_string();
                &["subscription", "use", "--id", &id, "--json"]
            }
            Self::Remove(value) => {
                id = value.to_string();
                &["subscription", "remove", "--id", &id]
            }
            Self::Detail(UpdateSource) => &["config", "update", "--json"],
            Self::Detail(Control(_, verb)) => &[verb.command()],
            Self::Detail(_) => unreachable!("Mihomo detail action"),
        };
        authorization::Task::start(
            "mihomoctl",
            args.iter().map(|arg| arg.to_string()).collect(),
            input,
        )
    }
    pub fn message(&self, data: &[u8]) -> Reply<String> {
        match self {
            Self::Use(_) | Self::Detail(UpdateSource) => {
                let data: Value = serde_json::from_slice(data).map_err(|_| "配置回执不是 JSON")?;
                data["message"]
                    .as_str()
                    .map(clean)
                    .ok_or_else(|| "配置回执缺少说明".into())
            }
            Self::Detail(Control(_, actions::Verb::Reload)) => {
                Ok("已发送重载请求，实际加载结果请查看日志".into())
            }
            Self::Add(..) => Ok("已添加订阅，未应用或切换".into()),
            Self::Edit { .. } => Ok(clean(String::from_utf8_lossy(data).trim())),
            Self::Remove(_) => Ok("已移除订阅".into()),
            _ => Ok("操作完成".into()),
        }
    }
}
impl Panel {
    pub fn paste(&mut self, text: &str) -> bool {
        let Mode::Url { value, .. } = &mut self.mode else {
            return false;
        };
        if text.chars().any(char::is_control) {
            self.notice = "请粘贴单行地址。".into();
        } else {
            value.push_str(text);
            self.notice.clear();
        }
        true
    }

    pub fn key(&mut self, code: KeyCode) -> Effect {
        let code = match &mut self.mode {
            Mode::Confirm { confirm, .. } => view::confirmation_key(confirm, code),
            _ => code,
        };
        let selected = self.subscriptions.get(self.focus).map(|entry| entry.id);
        let operation = match (&mut self.mode, code) {
            (Mode::List, KeyCode::Esc) => return Effect::Close,
            (Mode::List, KeyCode::Char('r')) => Operation::Refresh,
            (Mode::List, KeyCode::Enter | KeyCode::Char('a' | 'e' | 'd')) if self.stale => {
                return Effect::Stay
            }
            (_, KeyCode::Esc) => {
                self.notice.clear();
                self.mode = Mode::List;
                return Effect::Stay;
            }
            (Mode::List, KeyCode::Down | KeyCode::Up) => {
                self.scroll = None;
                self.focus = shift(
                    self.focus,
                    if code == KeyCode::Down { 1 } else { -1 },
                    self.subscriptions.len(),
                );
                return Effect::Stay;
            }
            (Mode::List, KeyCode::Char('a' | 'e')) => {
                let (id, name) = if code == KeyCode::Char('e') {
                    let Some(entry) = self.subscriptions.get(self.focus) else {
                        return Effect::Stay;
                    };
                    (Some(entry.id), entry.name.clone())
                } else {
                    (None, String::new())
                };
                self.notice.clear();
                self.mode = Mode::Name { id, name };
                return Effect::Stay;
            }
            (Mode::List, KeyCode::Char('d') | KeyCode::Enter) => {
                if let Some(id) = selected {
                    let remove = code == KeyCode::Char('d');
                    if self.active_id == Some(id) {
                        self.notice = if remove {
                            "不能移除当前订阅"
                        } else {
                            "已是当前订阅；刷新请用「更新当前配置」"
                        }
                        .into();
                    } else {
                        self.mode = Mode::Confirm {
                            remove,
                            id,
                            confirm: false,
                        };
                    }
                }
                return Effect::Stay;
            }
            (Mode::Name { name, .. }, KeyCode::Backspace) => {
                name.pop();
                return Effect::Stay;
            }
            (Mode::Name { name, .. }, KeyCode::Char(ch))
                if !ch.is_control() && name.len() < 128 =>
            {
                name.push(ch);
                return Effect::Stay;
            }
            (Mode::Name { id, name }, KeyCode::Enter) if !name.trim().is_empty() => {
                self.mode = Mode::Url {
                    id: *id,
                    name: name.trim().to_owned(),
                    value: String::new(),
                };
                return Effect::Stay;
            }
            (Mode::Url { value, .. }, KeyCode::Backspace) => {
                value.pop();
                self.notice.clear();
                return Effect::Stay;
            }
            (Mode::Url { value, .. }, KeyCode::Char(ch)) if !ch.is_control() => {
                value.push(ch);
                self.notice.clear();
                return Effect::Stay;
            }
            (Mode::Url { id, name, value }, KeyCode::Enter) => {
                let keep_url = id.is_some() && value.is_empty();
                if !keep_url
                    && (!value
                        .get(..8)
                        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
                        || value.len() == 8
                        || value.chars().any(char::is_whitespace))
                {
                    self.notice = "请输入完整的单行 HTTPS 地址。".into();
                    return Effect::Stay;
                }
                if let Some(id) = *id {
                    let rename = self
                        .subscriptions
                        .iter()
                        .any(|row| row.id == id && row.name != *name);
                    if !rename && keep_url {
                        self.notice = "订阅没有改动。".into();
                        self.mode = Mode::List;
                        return Effect::Stay;
                    }
                    Operation::Edit {
                        id,
                        name: rename.then(|| std::mem::take(name)),
                        url: (!keep_url).then(|| std::mem::take(value)),
                    }
                } else {
                    Operation::Add(std::mem::take(name), std::mem::take(value))
                }
            }
            (Mode::Confirm { remove, id, .. }, KeyCode::Char('y')) => {
                if *remove {
                    Operation::Remove(*id)
                } else {
                    Operation::Use(*id)
                }
            }
            _ => return Effect::Stay,
        };
        self.mode = Mode::List;
        Effect::Run(operation)
    }
}
