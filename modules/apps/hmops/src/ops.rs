use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    env, fs,
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
};

#[derive(Clone, Deserialize)]
pub struct Host {
    pub name: String,
    pub system: String,
    pub modules: Vec<String>,
}
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Module {
    Mihomo,
    Multica,
    Magpie,
}
impl Module {
    pub fn name(self) -> &'static str {
        match self {
            Self::Mihomo => "Mihomo",
            Self::Multica => "Multica",
            Self::Magpie => "Magpie",
        }
    }
    pub fn unit(self) -> &'static str {
        match self {
            Self::Mihomo => "mihomo.service",
            Self::Multica => "multica-daemon.service",
            Self::Magpie => "magpie.service",
        }
    }
    pub fn status(self) -> Result<Value, String> {
        if self == Self::Mihomo {
            let data = output("mihomoctl", &["status", "--json"])
                .map_err(|err| format!("{err}；请确认使用配套新版 mihomoctl"))?;
            let parsed: Value =
                serde_json::from_str(&data).map_err(|_| "控制器未返回 JSON 状态")?;
            if !parsed["state"].is_string() {
                return Err("控制器状态格式不兼容，请使用配套新版 mihomoctl".into());
            }
            return Ok(parsed);
        }
        let text = output(
            "systemctl",
            &[
                "--user",
                "show",
                "--property=LoadState,ActiveState,SubState",
                self.unit(),
            ],
        )?;
        Ok(json!(text
            .lines()
            .filter_map(|line| line.split_once('='))
            .collect::<std::collections::BTreeMap<_, _>>()))
    }
}
#[derive(PartialEq, Clone, Copy)]
pub enum Mode {
    Sync,
    Daily,
    All,
    Clean(Cleanup),
}
#[derive(Clone, Copy)]
pub struct Step {
    pub label: &'static str,
    program: &'static str,
    args: &'static [&'static str],
    in_repo: bool,
}
impl Step {
    const fn new(
        label: &'static str,
        program: &'static str,
        args: &'static [&'static str],
    ) -> Self {
        Self {
            label,
            program,
            args,
            in_repo: true,
        }
    }
    pub fn preflight(&self) -> bool {
        self.args.contains(&"--porcelain")
    }
    pub fn interactive(&self) -> bool {
        self.program != "flu" && !self.preflight()
    }
    pub fn command(&self, interactive: bool) -> Result<Command, String> {
        let mut cmd = Command::new(self.program);
        if self.in_repo {
            cmd.current_dir(repo()?);
        } else {
            cmd.current_dir(env::var_os("HOME").ok_or("缺少 HOME")?);
        }
        if !interactive {
            cmd.stdin(Stdio::null())
                .env("GIT_TERMINAL_PROMPT", "0")
                .env("HMOPS_NONINTERACTIVE", "1");
            if self.program == "sudo" {
                cmd.arg("-n");
            }
        }
        cmd.args(self.args);
        Ok(cmd)
    }
    pub fn exit_reason(&self, status: ExitStatus) -> Option<&'static str> {
        match (self.program, status.code()) {
            ("hms", Some(77)) => Some("用户环境已更新，系统配置待授权，请重试 hms"),
            ("hms", Some(70)) => Some("用户环境已更新，系统配置激活失败，请检查 hms 输出"),
            _ => None,
        }
    }
    pub fn execute(&self, interactive: bool, quiet: bool) -> Result<(), String> {
        let mut cmd = self.command(interactive)?;
        if self.preflight() {
            let result = cmd.output().map_err(|err| err.to_string())?;
            if !result.status.success() {
                return Err("无法读取仓库状态".into());
            }
            if !result.stdout.is_empty() {
                return Err("有本地改动，请先处理；未同步、暂存或重置".into());
            }
            return Ok(());
        }
        if quiet {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
        let status = cmd.status().map_err(|err| err.to_string())?;
        if status.success() {
            Ok(())
        } else if let Some(reason) = self.exit_reason(status) {
            Err(reason.into())
        } else {
            Err(format!(
                "{} ({status})；{}",
                self.program,
                if quiet {
                    "请单独检查此命令和工作区"
                } else {
                    "请检查终端中的命令输出"
                }
            ))
        }
    }
}
struct CleanTask {
    flag: &'static str,
    default_selected: bool,
    step: Step,
    scope: &'static str,
    preview: Option<(&'static str, &'static [&'static str])>,
}

const CLEAN_TASKS: [CleanTask; 4] = [
    CleanTask {
        flag: "--mise",
        default_selected: true,
        step: Step::new("mise 未使用版本", "mise", &["prune", "--tools"]),
        scope: "清理未使用的工具版本，先核对未追踪项目的固定版本",
        preview: Some(("mise", &["prune", "--tools", "--dry-run"])),
    },
    CleanTask {
        flag: "--apt",
        default_selected: true,
        step: Step::new("APT 过期缓存", "sudo", &["apt-get", "autoclean"]),
        scope: "仅清理已无法下载的软件包缓存",
        preview: None,
    },
    CleanTask {
        flag: "--autoremove",
        default_selected: false,
        step: Step::new("APT 无用依赖", "sudo", &["apt-get", "autoremove"]),
        scope: "卸载自动安装且不再需要的依赖，可能包含旧内核",
        preview: Some(("apt-get", &["-s", "autoremove"])),
    },
    CleanTask {
        flag: "--docker",
        default_selected: false,
        step: Step::new("Docker 未使用资源", "docker", &["system", "prune"]),
        scope: "删除已停止容器、闲置网络、悬空镜像及构建缓存，保留卷",
        preview: Some(("docker", &["system", "df"])),
    },
];

fn executable(name: &str) -> bool {
    env::split_paths(&env::var_os("PATH").unwrap_or_default()).any(|dir| {
        let path = dir.join(name);
        path.is_file() && rustix::fs::access(path, rustix::fs::Access::EXEC_OK).is_ok()
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Cleanup([Option<bool>; CLEAN_TASKS.len()]);

impl Cleanup {
    pub fn new(host: &Host, flags: &[&str]) -> Result<Self, String> {
        let apt = host.system.ends_with("-linux") && executable("apt-get") && executable("sudo");
        let mut choices = Self([None; CLEAN_TASKS.len()]);
        for (index, task) in CLEAN_TASKS.iter().enumerate() {
            let available = match task.flag {
                "--apt" | "--autoremove" => apt,
                _ => executable(task.step.program),
            };
            if available {
                choices.0[index] = Some(flags.is_empty() && task.default_selected);
            }
        }
        for flag in flags {
            let index = CLEAN_TASKS
                .iter()
                .position(|task| task.flag == *flag)
                .ok_or_else(|| format!("未知清理选项 {flag}"))?;
            *choices.0[index]
                .as_mut()
                .ok_or_else(|| format!("本机不可用：{flag}"))? = true;
        }
        Ok(choices)
    }

    pub fn options(&self) -> impl Iterator<Item = usize> + '_ {
        self.0
            .iter()
            .enumerate()
            .filter_map(|(index, value)| value.map(|_| index))
    }

    pub fn toggle(&mut self, index: usize) {
        if let Some(selected) = &mut self.0[index] {
            *selected = !*selected;
        }
    }

    pub fn choice(&self, index: usize) -> (String, &'static str) {
        let mark = if self.0[index] == Some(true) {
            "✓"
        } else {
            " "
        };
        let task = &CLEAN_TASKS[index];
        (format!("[{mark}] {}", task.step.label), task.scope)
    }

    fn selected(&self) -> impl Iterator<Item = &'static CleanTask> + '_ {
        CLEAN_TASKS
            .iter()
            .zip(self.0)
            .filter_map(|(task, checked)| (checked == Some(true)).then_some(task))
    }

    pub fn is_empty(&self) -> bool {
        !self.0.contains(&Some(true))
    }

    pub fn commands(&self) -> impl Iterator<Item = String> + '_ {
        self.selected()
            .map(|task| format!("{} {}", task.step.program, task.step.args.join(" ")))
    }

    pub fn details(self) -> String {
        let mut lines = vec![];
        for task in self.selected() {
            lines.push(format!("{} · {}", task.step.label, task.scope));
            if let Some((program, args)) = task.preview {
                lines.push(format!("› {} {}", program, args.join(" ")));
                match Command::new(program)
                    .args(args)
                    .current_dir(env::var_os("HOME").unwrap_or_default())
                    .env("NO_COLOR", "1")
                    .stdin(Stdio::null())
                    .output()
                {
                    Ok(out) => {
                        for data in [out.stdout, out.stderr] {
                            lines.extend(String::from_utf8_lossy(&data).lines().map(|line| {
                                line.chars().filter(|c| !c.is_control()).collect::<String>()
                            }));
                        }
                        if !out.status.success() {
                            lines.push(format!("预览失败（{}）", out.status));
                        }
                    }
                    Err(err) => lines.push(format!("预览失败：{err}")),
                }
            }
            lines.push(String::new());
        }
        lines.join("\n")
    }
}

pub fn failure(steps: &[Step], index: usize, reason: String) -> String {
    let pending = steps[index + 1..]
        .iter()
        .map(|item| item.label)
        .collect::<Vec<_>>()
        .join("、");
    format!(
        "{}失败：{reason}。已完成 {index} 步，不自动回滚；未执行：{}",
        steps[index].label,
        if pending.is_empty() { "无" } else { &pending }
    )
}
pub fn repo() -> Result<PathBuf, String> {
    Ok(PathBuf::from(env::var_os("HOME").ok_or("缺少 HOME")?).join(".config/home-manager"))
}
pub fn command(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|err| format!("{program}: {err}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} 未成功（{status}）"))
    }
}
pub fn output(program: &str, args: &[&str]) -> Result<String, String> {
    let result = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("{program}: {err}"))?;
    if !result.status.success() {
        return Err(format!("{program}：查询失败（{}）", result.status));
    }
    Ok(String::from_utf8_lossy(&result.stdout).trim().to_owned())
}
pub fn describe(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}
impl Host {
    pub fn load() -> Result<Self, String> {
        let base = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
            .ok_or("缺少用户配置目录")?;
        let raw = fs::read(base.join("hmops/host.json"))
            .map_err(|err| format!("无法读取主机清单；请确认主机启用 apps/hmops：{err}"))?;
        serde_json::from_slice(&raw).map_err(|err| format!("主机清单无效：{err}"))
    }
    pub fn has(&self, module: &str) -> bool {
        self.modules
            .iter()
            .any(|entry| entry.strip_prefix("apps/") == Some(module))
    }
    pub fn service_modules(&self) -> impl Iterator<Item = Module> + '_ {
        [Module::Multica, Module::Magpie, Module::Mihomo]
            .into_iter()
            .filter(|module| self.has(&module.name().to_ascii_lowercase()))
    }
    pub fn status(&self) -> Value {
        let mut services = serde_json::Map::new();
        for module in self.service_modules() {
            services.insert(
                module.name().to_ascii_lowercase(),
                module
                    .status()
                    .unwrap_or_else(|reason| json!({"error":reason})),
            );
        }
        json!({"host":self.name,"system":self.system,"modules":self.modules,"services":services})
    }
    pub fn steps(&self, mode: Mode) -> Vec<Step> {
        if let Mode::Clean(cleanup) = mode {
            return cleanup
                .selected()
                .map(|task| Step {
                    in_repo: false,
                    ..task.step
                })
                .collect();
        }
        let mac = self.system.ends_with("-darwin");
        let mut steps = vec![
            Step::new(
                "检查工作区",
                "git",
                &["status", "--porcelain", "--untracked-files=all"],
            ),
            Step::new("快进同步仓库", "git", &["pull", "--ff-only", "--no-rebase"]),
        ];
        if mode != Mode::Sync {
            steps.push(Step::new("更新锁文件", "flu", &[]))
        }
        steps.push(Step::new(
            if !mac && self.has("mihomo") {
                "检查并应用配置（按需授权）"
            } else {
                "检查并应用配置"
            },
            if mac { "drs" } else { "hms" },
            &[],
        ));
        if mode != Mode::Sync {
            steps.push(Step::new("更新全局工具", "mise", &["upgrade", "--global"]))
        }
        if mode == Mode::All {
            if mac {
                steps.push(Step::new(
                    "更新 macOS",
                    "/usr/sbin/softwareupdate",
                    &["-ia"],
                ))
            } else {
                steps.push(Step::new("更新系统软件索引", "sudo", &["apt", "update"]));
                steps.push(Step::new("升级系统软件", "sudo", &["apt", "upgrade"]));
            }
        }
        steps
    }
    pub fn execute(
        &self,
        mode: Mode,
        interactive: bool,
        machine: bool,
        mut emit: impl FnMut(String),
    ) -> Result<(), String> {
        let steps = self.steps(mode);
        for (index, step) in steps.iter().enumerate() {
            emit(format!("› {}", step.label));
            if let Err(reason) = step.execute(interactive, machine) {
                if machine {
                    println!(
                        "{}",
                        json!({"ok":false,"code":"STEP_FAILED","step":step.program,"stage":step.label,
                        "completed":steps[..index].iter().map(|step|step.label).collect::<Vec<_>>(),
                        "remaining":steps[index+1..].iter().map(|step|step.label).collect::<Vec<_>>(),"reason":reason})
                    );
                }
                return Err(failure(&steps, index, reason));
            }
            emit(format!("✓ {}", step.label));
        }
        if machine {
            println!(
                "{}",
                json!({"ok":true,"completed":steps.iter().map(|step|step.label).collect::<Vec<_>>() })
            );
        }
        Ok(())
    }
}
