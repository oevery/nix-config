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
}
#[derive(Default)]
pub(super) enum Mode {
    #[default]
    List,
    Name(String),
    Url {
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
    Changed,
}

fn invoke(args: &[&str], input: Option<&str>) -> Reply<Vec<u8>> {
    let mut child = Command::new("mihomoctl")
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::inherit()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|err| err.to_string())?;
    let written = input.map(|value| writeln!(child.stdin.take().unwrap(), "{value}"));
    let result = child.wait_with_output().map_err(|err| err.to_string())?;
    if !result.status.success() {
        return Err(format!("控制器操作未成功（{}）", result.status));
    }
    if let Some(Err(_)) = written {
        return Err("未能发送订阅地址".into());
    }
    Ok(result.stdout)
}

pub(super) fn apply_message(args: &[&str]) -> Reply<String> {
    let data: Value =
        serde_json::from_slice(&invoke(args, None)?).map_err(|_| "配置回执不是 JSON")?;
    data["message"]
        .as_str()
        .map(clean)
        .ok_or_else(|| "配置回执缺少说明".into())
}

impl Panel {
    pub fn load() -> Reply<Self> {
        serde_json::from_slice(&invoke(&["subscription", "list", "--json"], None)?)
            .map_err(|_| "无法解析订阅列表，请检查控制器版本".into())
    }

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

    fn invalidate(&mut self, reason: String) {
        self.subscriptions.clear();
        self.active_id = None;
        self.focus = 0;
        self.scroll = None;
        self.notice = format!("{reason}；按 r 刷新列表。");
    }

    pub fn key(&mut self, code: KeyCode, display: &mut Display) -> Reply<Effect> {
        let code = match &mut self.mode {
            Mode::Confirm { confirm, .. } => view::confirmation_key(confirm, code),
            _ => code,
        };
        let selected = self.subscriptions.get(self.focus).map(|entry| entry.id);
        let result = match (&mut self.mode, code) {
            (Mode::List, KeyCode::Esc) => return Ok(Effect::Close),
            (Mode::List, KeyCode::Char('r')) => Ok(String::new()),
            (_, KeyCode::Esc) => {
                self.notice.clear();
                self.mode = Mode::List;
                return Ok(Effect::Stay);
            }
            (Mode::List, KeyCode::Down | KeyCode::Up) => {
                self.scroll = None;
                self.focus = shift(
                    self.focus,
                    if code == KeyCode::Down { 1 } else { -1 },
                    self.subscriptions.len(),
                );
                return Ok(Effect::Stay);
            }
            (Mode::List, KeyCode::Char('a')) => {
                self.notice.clear();
                self.mode = Mode::Name(String::new());
                return Ok(Effect::Stay);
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
                return Ok(Effect::Stay);
            }
            (Mode::Name(name), KeyCode::Backspace) => {
                name.pop();
                return Ok(Effect::Stay);
            }
            (Mode::Name(name), KeyCode::Char(ch)) if !ch.is_control() && name.len() < 128 => {
                name.push(ch);
                return Ok(Effect::Stay);
            }
            (Mode::Name(name), KeyCode::Enter) if !name.trim().is_empty() => {
                self.mode = Mode::Url {
                    name: name.trim().to_owned(),
                    value: String::new(),
                };
                return Ok(Effect::Stay);
            }
            (Mode::Url { value, .. }, KeyCode::Backspace) => {
                value.pop();
                self.notice.clear();
                return Ok(Effect::Stay);
            }
            (Mode::Url { value, .. }, KeyCode::Char(ch)) if !ch.is_control() => {
                value.push(ch);
                self.notice.clear();
                return Ok(Effect::Stay);
            }
            (Mode::Url { name, value }, KeyCode::Enter) => {
                if !value
                    .get(..8)
                    .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
                    || value.len() == 8
                    || value.chars().any(char::is_whitespace)
                {
                    self.notice = "请输入完整的单行 HTTPS 地址。".into();
                    return Ok(Effect::Stay);
                }
                display
                    .native(Page::Authorization, "添加订阅", || {
                        invoke(&["subscription", "add", "--stdin", "--", name], Some(value))?;
                        Ok("已添加订阅，未应用或切换".into())
                    })
                    .map_err(|e| e.to_string())?
            }
            (Mode::Confirm { remove, id, .. }, KeyCode::Char('y')) => display
                .native(
                    Page::Authorization,
                    if *remove {
                        "移除订阅"
                    } else {
                        "应用订阅"
                    },
                    || {
                        if *remove {
                            invoke(&["subscription", "remove", "--id", &id.to_string()], None)?;
                            Ok("已移除订阅".into())
                        } else {
                            apply_message(&[
                                "subscription",
                                "use",
                                "--id",
                                &id.to_string(),
                                "--json",
                            ])
                        }
                    },
                )
                .map_err(|e| e.to_string())?,
            _ => return Ok(Effect::Stay),
        };
        self.mode = Mode::List;
        let notice = match result {
            Ok(notice) => notice,
            Err(reason) => {
                self.invalidate(format!("× {reason}"));
                return Ok(Effect::Changed);
            }
        };
        match display
            .native(Page::Authorization, "刷新订阅列表", Self::load)
            .map_err(|e| e.to_string())?
        {
            Ok(mut fresh) => {
                fresh.focus = selected
                    .and_then(|id| fresh.subscriptions.iter().position(|entry| entry.id == id))
                    .unwrap_or(0);
                *self = fresh;
                self.notice = notice;
            }
            Err(reason) => {
                self.invalidate(
                    format!("{notice} 列表未刷新：{reason}")
                        .trim_start()
                        .to_owned(),
                );
            }
        }
        Ok(Effect::Changed)
    }
}
