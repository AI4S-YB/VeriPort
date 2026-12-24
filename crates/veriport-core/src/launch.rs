//! 检测、配置和启动 Claude Code。
//!
//! 一次移植是一个无头的 Claude Code 进程：加载 VeriPort 插件，从 `/veriport:port <一句话>` 开始。
//! 这个模块做三件事，命令行（`veriport doctor`、`launch`、`runs`）和界面的“运行”页共用：
//!
//! - **检测**：本机有没有 `claude` 和 `veriport`，插件目录在哪，模型网关通不通、有哪些模型。
//! - **配置**：用哪个模型（主会话和角色 Agent 可以不同）、怎么连（经网关，还是用自己的登录）、
//!   权限模式、时间上限。只对启动的那一个进程设环境变量，不改用户自己的 Claude Code 配置。
//! - **启动和查看**：进程脱离界面运行，逐条消息记在工作目录的 `.veriport-runs/` 下；
//!   可以列出、查看最近在做什么、停止。只停止从这里启动的进程。

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::attest::config_dir;
use crate::project::Project;

/// 运行记录放在工作目录下的这个子目录里。
pub const RUNS_DIR: &str = ".veriport-runs";
pub const DEFAULT_GATEWAY: &str = "http://127.0.0.1:3425";
/// 权限模式。`acceptEdits`（试运行）：可以读写文件，运行命令仍要许可，无头模式下即被拒绝，
/// 所以流程会停在第一步；只用来确认模型、网关和插件都通。
/// `bypassPermissions`（正式运行）：命令不经确认直接运行；移植要构建和运行参考软件，需要这一档。
pub const PERMISSION_MODES: [&str; 2] = ["acceptEdits", "bypassPermissions"];

// ───────────────────────── 检测 ─────────────────────────

#[derive(Debug, Clone, Default)]
pub struct Tool {
    pub path: Option<PathBuf>,
    pub version: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// 被用户排除（`blocked_models`）：列出来但不能选。
    pub blocked: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Gateway {
    pub url: String,
    pub reachable: bool,
    pub models: Vec<Model>,
    pub problem: String,
}

#[derive(Debug, Clone, Default)]
pub struct Detection {
    pub claude: Tool,
    pub veriport: Tool,
    /// VeriPort 插件所在的目录（含 `.claude-plugin/plugin.json`）。
    pub plugin: Option<PathBuf>,
    pub gateway: Gateway,
    /// 用户排除的模型。
    pub blocked: Vec<String>,
}

impl Detection {
    /// 还缺什么，缺了就启动不了。
    pub fn problems(&self, via_gateway: bool) -> Vec<String> {
        let mut problems = Vec::new();
        if self.claude.path.is_none() {
            problems.push(t!("claude command not found: install Claude Code first", "没有找到 claude 命令：先安装 Claude Code").to_string());
        }
        if self.veriport.path.is_none() {
            problems.push(
                t!(
                    "veriport command not found: the plugin's hooks call it (cargo install --path crates/veriport-cli)",
                    "没有找到 veriport 命令：插件的 hook 要调用它（cargo install --path crates/veriport-cli）"
                )
                .to_string(),
            );
        }
        if self.plugin.is_none() {
            problems.push(
                t!(
                    "VeriPort plugin directory not found: point the environment variable VERIPORT_PLUGIN_DIR at the source directory",
                    "没有找到 VeriPort 插件目录：用环境变量 VERIPORT_PLUGIN_DIR 指向源码目录"
                )
                .to_string(),
            );
        }
        if via_gateway && !self.gateway.reachable {
            problems.push(tf!("cannot reach the model gateway {}: {}", "模型网关 {} 连不上：{}", self.gateway.url, self.gateway.problem));
        }
        problems
    }
}

/// 图形界面从 Finder 启动时 PATH 很短，所以除了 PATH 还看几个常见的安装位置。
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    if let Ok(exe) = std::env::current_exe() {
        dirs.extend(exe.parent().map(Path::to_path_buf));
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel in [".local/bin", ".cargo/bin", ".claude/local", ".npm-global/bin"] {
            dirs.push(home.join(rel));
        }
    }
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    dirs
}

pub fn which(name: &str) -> Option<PathBuf> {
    search_dirs().into_iter().map(|dir| dir.join(name)).find(|path| is_executable(path))
}

fn is_executable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn version_of(path: &Path) -> String {
    let output = Command::new(path).arg("--version").stdin(Stdio::null()).output();
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout).lines().next().unwrap_or_default().trim().to_string(),
        Err(error) => tf!("cannot run: {error}", "无法运行：{error}"),
    }
}

fn tool(name: &str) -> Tool {
    match which(name) {
        Some(path) => Tool { version: version_of(&path), path: Some(path) },
        None => Tool::default(),
    }
}

/// 插件目录：环境变量指定的，或者从本程序所在位置向上找（源码目录里构建出来的程序）。
pub fn plugin_dir() -> Option<PathBuf> {
    let has_plugin = |dir: &Path| dir.join(".claude-plugin/plugin.json").is_file();
    if let Some(dir) = std::env::var_os("VERIPORT_PLUGIN_DIR").map(PathBuf::from) {
        return has_plugin(&dir).then_some(dir);
    }
    let exe = std::env::current_exe().ok()?;
    let exe = exe.canonicalize().unwrap_or(exe);
    exe.ancestors().find(|dir| has_plugin(dir)).map(Path::to_path_buf)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct UserConfig {
    blocked_models: Vec<String>,
}

/// 用户排除的模型：`<配置目录>/launch.json` 里的 `blocked_models`，加上环境变量
/// `VERIPORT_BLOCKED_MODELS`（逗号分隔）。写的是模型编号或其中的一段，例如 `deepseek-v4-pro`。
pub fn blocked_models() -> Vec<String> {
    let mut blocked: Vec<String> = fs::read_to_string(config_dir().join("launch.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<UserConfig>(&text).ok())
        .map(|config| config.blocked_models)
        .unwrap_or_default();
    if let Ok(extra) = std::env::var("VERIPORT_BLOCKED_MODELS") {
        blocked.extend(extra.split(',').map(str::to_string));
    }
    blocked.retain(|item| !item.trim().is_empty());
    blocked.iter_mut().for_each(|item| *item = item.trim().to_string());
    blocked.sort();
    blocked.dedup();
    blocked
}

pub fn is_blocked(model: &str, blocked: &[String]) -> bool {
    blocked.iter().any(|pattern| model == pattern || model.contains(pattern.as_str()))
}

/// 网关的模型列表（兼容 OpenAI 的 `/v1/models`）。用 curl，不为这一处引入 HTTP 库。
pub fn parse_models(text: &str, blocked: &[String]) -> Result<Vec<Model>> {
    let value: serde_json::Value = serde_json::from_str(text).context(t!("the gateway did not return JSON", "网关返回的不是 JSON"))?;
    let Some(items) = value.get("data").and_then(|data| data.as_array()) else {
        bail!("{}", t!("the gateway's response has no model list", "网关的返回里没有模型列表"));
    };
    let mut models: Vec<Model> = items
        .iter()
        .filter_map(|item| {
            let id = item.get("id")?.as_str()?.to_string();
            let name = item.get("display_name").and_then(|name| name.as_str()).unwrap_or(&id).to_string();
            Some(Model { blocked: is_blocked(&id, blocked), id, name })
        })
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);
    Ok(models)
}

pub fn probe_gateway(url: &str, blocked: &[String]) -> Gateway {
    let url = url.trim_end_matches('/').to_string();
    let mut gateway = Gateway { url: url.clone(), ..Default::default() };
    let Some(curl) = which("curl") else {
        gateway.problem = t!("curl not found, cannot query the gateway", "没有 curl，无法查询网关").to_string();
        return gateway;
    };
    let output = Command::new(curl)
        .args(["-s", "-S", "--max-time", "4", &format!("{url}/v1/models")])
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) if output.status.success() => match parse_models(&String::from_utf8_lossy(&output.stdout), blocked) {
            Ok(models) => {
                gateway.reachable = true;
                gateway.models = models;
            }
            Err(error) => gateway.problem = format!("{error:#}"),
        },
        Ok(output) => gateway.problem = String::from_utf8_lossy(&output.stderr).trim().to_string(),
        Err(error) => gateway.problem = format!("{error}"),
    }
    gateway
}

pub fn detect(gateway: &str) -> Detection {
    let blocked = blocked_models();
    Detection {
        claude: tool("claude"),
        veriport: tool("veriport"),
        plugin: plugin_dir(),
        gateway: probe_gateway(gateway, &blocked),
        blocked,
    }
}

// ───────────────────────── 配置 ─────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 一句话，例如“用 Rust 重写 fastx_trimmer”。
    pub request: String,
    /// 主会话的模型。经网关时必填；用自己的登录时留空表示 Claude Code 的默认模型。
    pub model: String,
    /// 角色 Agent 的模型；空表示与主会话相同。
    pub subagent_model: String,
    /// 模型网关的地址；空表示用用户自己的 Claude Code 登录和配置。
    pub gateway: String,
    pub permission_mode: String,
    /// 时间上限，小时；0 表示不限。到时间进程被结束。
    pub max_hours: f64,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            request: String::new(),
            model: String::new(),
            subagent_model: String::new(),
            gateway: DEFAULT_GATEWAY.to_string(),
            permission_mode: PERMISSION_MODES[0].to_string(),
            max_hours: 3.0,
        }
    }
}

impl Config {
    pub fn via_gateway(&self) -> bool {
        !self.gateway.trim().is_empty()
    }

    /// 现在能不能启动；不能的话是为什么。
    pub fn problems(&self, detection: &Detection) -> Vec<String> {
        let mut problems = detection.problems(self.via_gateway());
        if self.request.trim().is_empty() {
            problems.push(
                t!(
                    "the request is empty: say what to do (one sentence, e.g. rewrite fastx_trimmer in Rust)",
                    "还没有写要做什么（一句话，例如：用 Rust 重写 fastx_trimmer）"
                )
                .to_string(),
            );
        }
        if self.via_gateway() && self.model.trim().is_empty() {
            problems.push(t!("running through the gateway requires choosing a model", "经网关运行需要选一个模型").to_string());
        }
        for model in [&self.model, &self.subagent_model] {
            if !model.is_empty() && is_blocked(model, &detection.blocked) {
                problems.push(tf!("model {model} is excluded (blocked_models)", "模型 {model} 已被排除（blocked_models）"));
            }
        }
        if !PERMISSION_MODES.contains(&self.permission_mode.as_str()) {
            problems.push(tf!("the permission mode must be {}", "权限模式只能是 {}", PERMISSION_MODES.join(" | ")));
        }
        problems
    }
}

/// 上一次用的配置，记在工作目录里，下次打开界面时带出来。
pub fn load_config(workdir: &Path) -> Config {
    fs::read_to_string(workdir.join(RUNS_DIR).join("last.json"))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_config(workdir: &Path, config: &Config) -> Result<()> {
    let dir = workdir.join(RUNS_DIR);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("last.json"), serde_json::to_string_pretty(config)? + "\n")?;
    Ok(())
}

// ───────────────────────── 启动 ─────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub config: Config,
    pub workdir: PathBuf,
    pub pid: u32,
    pub started_at: String,
    /// 逐条消息（stream-json）。
    pub log: PathBuf,
    pub errors: PathBuf,
    /// 进程结束时写下退出码的文件。
    pub exit: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    /// 正常结束。
    Finished,
    /// 以非零状态结束，或被停止、到了时间上限。
    Failed(i32),
    /// 进程不在了，也没有留下退出码（例如机器重启）。
    Lost,
}

impl State {
    pub fn label(self) -> String {
        match self {
            State::Running => t!("running", "运行中").to_string(),
            State::Finished => t!("finished", "已结束").to_string(),
            State::Failed(143) | State::Failed(137) => t!("stopped", "已停止").to_string(),
            State::Failed(code) => tf!("exited with an error (status {code})", "出错退出（状态码 {code}）"),
            State::Lost => t!("the process is gone and left no result", "进程已不在，没有留下结果").to_string(),
        }
    }
}

fn slug(text: &str) -> String {
    let slug: String = text.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') { c } else { '_' }).collect();
    if slug.is_empty() { "default".to_string() } else { slug }
}

/// 启动一次运行。进程脱离调用者：界面或命令行退出后它继续运行。
pub fn start(workdir: &Path, config: &Config, detection: &Detection) -> Result<Run> {
    let problems = config.problems(detection);
    if !problems.is_empty() {
        bail!("{}", problems.join(t!("; ", "；")));
    }
    let (Some(claude), Some(veriport), Some(plugin)) = (&detection.claude.path, &detection.veriport.path, &detection.plugin) else {
        bail!("{}", t!("the detection result is incomplete", "检测结果不完整"));
    };
    fs::create_dir_all(workdir).with_context(|| tf!("cannot create {}", "无法创建 {}", workdir.display()))?;
    let workdir = workdir.canonicalize()?;
    let runs = workdir.join(RUNS_DIR);
    fs::create_dir_all(&runs)?;
    save_config(&workdir, config)?;

    let stamp = chrono::Local::now();
    let id = format!("{}-{}", stamp.format("%Y%m%d-%H%M%S"), slug(&config.model));
    let (log, errors, exit) = (runs.join(format!("{id}.jsonl")), runs.join(format!("{id}.err")), runs.join(format!("{id}.exit")));

    // 包一层 sh，做三件事：
    // - 滤掉“思考进度”事件。它们占原始输出的九成（实测 30 秒 1.2 MB），几小时的运行会写满磁盘；
    // - 时间上限；
    // - 结束时写下退出码。
    // 整个进程组一起结束：`stop` 向进程组发信号，这里的 trap 负责善后。
    let script = r#"
part="$VERIPORT_RUN_EXIT.part"
( "$@"; echo $? > "$part" ) | grep --line-buffered -v '"subtype":"thinking_tokens"' > "$VERIPORT_RUN_LOG" &
pipeline=$!
# 时间上限由这个 shell 自己看着，不交给旁路的计时子进程：那个子进程的命令行里带着任务文字，
# 模型一句 `pkill -f <任务里的词>` 就会把它结束，上限从此失效（真实运行里发生过）。
# 这个 shell 捕获 TERM，又是模型所有进程的祖先，同样的命令结束不了它。
deadline=0
if [ "$VERIPORT_RUN_SECONDS" -gt 0 ]; then deadline=$(( $(date +%s) + VERIPORT_RUN_SECONDS )); fi
trap : TERM INT
said=
while kill -0 "$pipeline" 2>/dev/null; do
    if [ "$deadline" -eq 0 ]; then
        wait "$pipeline"
    elif [ "$(date +%s)" -ge "$deadline" ]; then
        if [ -z "$said" ]; then echo "到达时间上限，已停止" >&2; said=1; fi
        # 到点结束整个进程组：模型启动的子进程也握着输出管道，只结束 claude 不够。
        kill -s TERM -- "-$$" 2>/dev/null
        sleep 1
    else
        sleep 1
    fi
done
status=$(cat "$part" 2>/dev/null || echo 143)
rm -f "$part"
echo "$status" > "$VERIPORT_RUN_EXIT"
# 收尾：计时器和可能残留的子进程。
trap '' TERM
kill -s TERM -- "-$$" 2>/dev/null
exit "$status"
"#;
    // 脚本写进出错记录的那句话跟随输出语言；脚本本身不变。
    let script = script.replace("到达时间上限，已停止", t!("time limit reached, stopped", "到达时间上限，已停止"));
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).arg("veriport-run").arg(claude);
    command.arg("-p").arg(format!("/veriport:port {}", config.request.trim()));
    if !config.model.is_empty() {
        command.arg("--model").arg(&config.model);
    }
    command.arg("--plugin-dir").arg(plugin);
    command.arg("--permission-mode").arg(&config.permission_mode);
    command.args(["--output-format", "stream-json", "--verbose"]);
    command.current_dir(&workdir);

    // hook 要能找到 veriport 和 claude。
    let mut path: Vec<PathBuf> = [veriport, claude].iter().filter_map(|tool| tool.parent().map(Path::to_path_buf)).collect();
    path.extend(std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect::<Vec<_>>()).unwrap_or_default());
    path.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    command.env("PATH", std::env::join_paths(path)?);
    // Agent 的提示词引用的是英文输出：不管启动它的人在终端里用什么语言，这次会话里 veriport 都说英文。
    // 报告的语言是项目自己的设置，不受影响。
    command.env(crate::lang::ENV, "en");
    command.env("VERIPORT_RUN_SECONDS", format!("{}", (config.max_hours.max(0.0) * 3600.0) as u64));
    command.env("VERIPORT_RUN_EXIT", &exit);
    command.env("VERIPORT_RUN_LOG", &log);
    if config.via_gateway() {
        // 只对这一个进程生效：独立的配置目录，用户平时的登录、设置和插件不会被带进来，也不会被改动。
        let home = runs.join("claude-config").join(slug(&config.model));
        fs::create_dir_all(&home)?;
        let subagent = if config.subagent_model.is_empty() { &config.model } else { &config.subagent_model };
        let key = std::env::var("VERIPORT_GATEWAY_KEY").unwrap_or_else(|_| "local-gateway".to_string());
        command
            .env("CLAUDE_CONFIG_DIR", &home)
            .env("ANTHROPIC_BASE_URL", config.gateway.trim_end_matches('/'))
            .env("ANTHROPIC_AUTH_TOKEN", key)
            .env("ANTHROPIC_MODEL", &config.model)
            .env("ANTHROPIC_DEFAULT_HAIKU_MODEL", &config.model)
            .env("ANTHROPIC_SMALL_FAST_MODEL", &config.model)
            .env("CLAUDE_CODE_SUBAGENT_MODEL", subagent)
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    } else if !config.subagent_model.is_empty() {
        command.env("CLAUDE_CODE_SUBAGENT_MODEL", &config.subagent_model);
    }
    fs::File::create(&log)?;
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(fs::File::create(&errors)?);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command.spawn().context(t!("cannot start Claude Code", "无法启动 Claude Code"))?;
    let run = Run {
        id: id.clone(),
        config: config.clone(),
        workdir,
        pid: child.id(),
        started_at: stamp.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        log,
        errors,
        exit,
    };
    fs::write(runs.join(format!("{id}.run.json")), serde_json::to_string_pretty(&run)? + "\n")?;
    // 不等它结束：句柄丢掉后进程继续运行，由 sh 那一层写下退出码。
    drop(child);
    Ok(run)
}

/// 工作目录下的全部运行，最新的在前。
pub fn list(workdir: &Path) -> Vec<Run> {
    let mut runs: Vec<Run> = fs::read_dir(workdir.join(RUNS_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().ends_with(".run.json"))
        .filter_map(|entry| serde_json::from_str(&fs::read_to_string(entry.path()).ok()?).ok())
        .collect();
    runs.sort_by(|a, b| b.id.cmp(&a.id));
    runs
}

fn alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        // SAFETY: 信号 0 只检查进程是否存在，不发送任何信号。
        unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

impl Run {
    pub fn state(&self) -> State {
        match fs::read_to_string(&self.exit).ok().and_then(|text| text.trim().parse::<i32>().ok()) {
            Some(0) => State::Finished,
            Some(code) => State::Failed(code),
            None if alive(self.pid) => State::Running,
            None => State::Lost,
        }
    }

    /// 已经运行了多久（结束的运行按记录文件最后一次写入算）。
    pub fn elapsed(&self) -> Option<chrono::Duration> {
        let started = chrono::DateTime::parse_from_rfc3339(&self.started_at).ok()?;
        let end = if self.state() == State::Running {
            chrono::Local::now().fixed_offset()
        } else {
            let modified = fs::metadata(&self.log).ok()?.modified().ok()?;
            chrono::DateTime::<chrono::Local>::from(modified).fixed_offset()
        };
        Some(end - started)
    }

    /// 运行了多久，给人看的写法。
    pub fn elapsed_text(&self) -> String {
        match self.elapsed() {
            Some(elapsed) if elapsed.num_minutes() >= 60 => tf!("{} h {} min", "{} 小时 {} 分", elapsed.num_hours(), elapsed.num_minutes() % 60),
            Some(elapsed) => tf!("{} min {} s", "{} 分 {} 秒", elapsed.num_minutes(), elapsed.num_seconds() % 60),
            None => String::new(),
        }
    }

    /// 停止这次运行：向它的进程组发终止信号。只对从这里启动、仍在运行的进程有效。
    pub fn stop(&self) -> Result<()> {
        if self.state() != State::Running {
            bail!("{}", t!("this run is no longer running", "这次运行已经不在运行"));
        }
        #[cfg(unix)]
        // SAFETY: 进程组是 start 里为这次运行新建的，组号等于记录下来的 pid。
        unsafe {
            libc::killpg(self.pid as libc::pid_t, libc::SIGTERM);
        }
        if !self.exit.exists() {
            // sh 那一层可能来不及写退出码；补上，免得状态一直显示“进程已不在”。
            let _ = fs::write(&self.exit, "143\n");
        }
        Ok(())
    }

    /// 这次运行建立或续跑的项目：工作目录本身，或它下面有 `veriport/guard.json` 的子目录，取最近改动的。
    pub fn project(&self) -> Option<PathBuf> {
        projects(&self.workdir).into_iter().next()
    }

    pub fn progress(&self) -> Progress {
        progress(&self.log, &self.errors)
    }
}

/// 目录本身或它的直接子目录里的 VeriPort 项目，最近有动静的在前。
pub fn projects(workdir: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    let mut consider = |dir: PathBuf| {
        if dir.join(crate::project::GUARD).is_file() {
            let touched = ["veriport/events.jsonl", "veriport/ledger.md", crate::project::GUARD]
                .iter()
                .filter_map(|rel| fs::metadata(dir.join(rel)).ok()?.modified().ok())
                .max()
                .unwrap_or(std::time::UNIX_EPOCH);
            found.push((touched, dir));
        }
    };
    if let Some(root) = Project::find_root(workdir) {
        consider(root);
    }
    for entry in fs::read_dir(workdir).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            consider(entry.path());
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0));
    found.dedup_by(|a, b| a.1 == b.1);
    found.into_iter().map(|(_, dir)| dir).collect()
}

// ───────────────────────── 查看 ─────────────────────────

#[derive(Debug, Clone, Default)]
pub struct Progress {
    /// 最近在做什么：模型说的话和它调用的工具，最新的在后。
    pub recent: Vec<String>,
    /// `recent` 里每一行是谁说的，与它等长：`main`、角色名（`profiler` 等）、
    /// 分不清是哪个角色时是 `agent`；不属于任何角色的行（未获许可）为空。
    pub who: Vec<String>,
    /// 结束时 Claude Code 给出的汇总（回合数、用时、是否出错）。
    pub result: Option<String>,
    /// 出错信息的最后几行。
    pub errors: String,
    pub bytes: u64,
}

const TAIL_BYTES: u64 = 256 * 1024;
const RECENT: usize = 6;

fn tail(path: &Path, limit: u64) -> (String, u64) {
    let Ok(mut file) = fs::File::open(path) else { return (String::new(), 0) };
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(size.saturating_sub(limit)));
    let mut bytes = Vec::new();
    let _ = file.read_to_end(&mut bytes);
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if size > limit {
        // 开头可能是半行，丢掉。
        text = text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default();
    }
    (text, size)
}

fn clip(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        flat
    } else {
        flat.chars().take(max).collect::<String>() + "…"
    }
}

/// 记录里出现过的角色调度：Agent 工具调用的编号 → 角色名（去掉插件前缀）。
/// 角色 Agent 的每条消息都带着这个编号，据此知道是哪个角色在说话。
fn roles_in(text: &str) -> BTreeMap<String, String> {
    let mut roles = BTreeMap::new();
    for line in text.lines().filter(|line| line.contains("\"subagent_type\"")) {
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let blocks = value.pointer("/message/content").and_then(|content| content.as_array());
        for block in blocks.into_iter().flatten() {
            let role = block.pointer("/input/subagent_type").and_then(|role| role.as_str());
            if let (Some(id), Some(role)) = (block.get("id").and_then(|id| id.as_str()), role) {
                roles.insert(id.to_string(), role.rsplit(':').next().unwrap_or(role).to_string());
            }
        }
    }
    roles
}

/// 把一行 stream-json 变成一句人能看的话；不值得显示的返回空。
pub fn describe(line: &str) -> Option<String> {
    describe_as(line, &BTreeMap::new()).map(|(_, text)| text)
}

/// 同 [`describe`]，并说出这一行是谁说的（见 [`Progress::who`]）。
pub fn describe_as(line: &str, roles: &BTreeMap<String, String>) -> Option<(String, String)> {
    let value: serde_json::Value = serde_json::from_str(line).ok()?;
    let text = match value.get("type")?.as_str()? {
        "assistant" => {
            let key = match value.get("parent_tool_use_id").and_then(|parent| parent.as_str()) {
                None => "main",
                Some(parent) => roles.get(parent).map(String::as_str).unwrap_or("agent"),
            };
            let who = match key {
                "agent" => t!("role agent", "角色 Agent").to_string(),
                key => crate::events::actor_label(key),
            };
            let mut parts = Vec::new();
            for block in value.pointer("/message/content")?.as_array()? {
                match block.get("type").and_then(|kind| kind.as_str()) {
                    Some("text") => parts.push(clip(block.get("text")?.as_str()?, 120)),
                    Some("tool_use") => {
                        let name = block.get("name").and_then(|name| name.as_str()).unwrap_or(t!("tool", "工具"));
                        let input = block.get("input");
                        let detail = ["command", "file_path", "description", "pattern", "prompt"]
                            .iter()
                            .find_map(|key| input?.get(key)?.as_str())
                            .unwrap_or_default();
                        parts.push(tf!("{name}: {}", "{name}：{}", clip(detail, 100)));
                    }
                    _ => {}
                }
            }
            parts.retain(|part| !part.trim().is_empty());
            if parts.is_empty() {
                return None;
            }
            return Some((key.to_string(), tf!("{who}  {}", "{who}　{}", parts.join(t!("  |  ", "　｜　")))));
        }
        // 试运行模式下命令得不到许可：让用户看到流程为什么不往下走。
        "system" if value.get("subtype").and_then(|kind| kind.as_str()) == Some("permission_denied") => {
            let tool = value.get("tool_name").and_then(|name| name.as_str()).unwrap_or(t!("tool", "工具"));
            let message = value.get("message").and_then(|text| text.as_str()).unwrap_or_default();
            tf!("not permitted  {tool}: {}", "未获许可　{tool}：{}", clip(message, 110))
        }
        "result" => {
            let turns = value.get("num_turns").and_then(|turns| turns.as_u64()).unwrap_or(0);
            let minutes = value.get("duration_ms").and_then(|ms| ms.as_f64()).unwrap_or(0.0) / 60000.0;
            let failed = value.get("is_error").and_then(|flag| flag.as_bool()).unwrap_or(false);
            let text = value.get("result").and_then(|text| text.as_str()).unwrap_or_default();
            tf!(
                "{}, {turns} turns, {minutes:.1} min: {}",
                "{}，{turns} 个回合，{minutes:.1} 分钟：{}",
                if failed { t!("ended with an error", "出错结束") } else { t!("finished", "结束") },
                clip(text, 160)
            )
        }
        _ => return None,
    };
    Some((String::new(), text))
}

pub fn progress(log: &Path, errors: &Path) -> Progress {
    let (text, bytes) = tail(log, TAIL_BYTES);
    let mut progress = Progress { bytes, ..Default::default() };
    let mut roles = roles_in(&text);
    // 角色干得久了，调度它的那一行早已不在末尾这一段里：这时才把整份记录过一遍，只解析提到调度的行。
    let unknown = text.lines().any(|line| {
        line.split_once("\"parent_tool_use_id\":\"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .is_some_and(|(parent, _)| !roles.contains_key(parent))
    });
    if unknown && bytes > TAIL_BYTES {
        if let Ok(file) = fs::File::open(log) {
            let lines = std::io::BufRead::lines(std::io::BufReader::new(file)).map_while(Result::ok);
            for line in lines.filter(|line| line.contains("\"subagent_type\"")) {
                roles.extend(roles_in(&line));
            }
        }
    }
    for line in text.lines() {
        let Some((who, described)) = describe_as(line, &roles) else { continue };
        if line.contains("\"type\":\"result\"") {
            progress.result = Some(described);
        } else {
            progress.recent.push(described);
            progress.who.push(who);
        }
    }
    let keep = progress.recent.len().saturating_sub(RECENT);
    progress.recent.drain(..keep);
    progress.who.drain(..keep);
    let (stderr, _) = tail(errors, 4096);
    progress.errors = stderr.lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
    progress
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_listed_and_blocked_ones_marked() {
        let text = r#"{"data":[{"id":"deepseek/deepseek-v4-pro","display_name":"DeepSeek V4 Pro"},{"id":"deepseek/deepseek-flash"},{"id":"auto/kimi-k3","display_name":"Kimi K3"}]}"#;
        let models = parse_models(text, &["deepseek-v4-pro".to_string()]).unwrap();
        let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
        assert_eq!(ids, ["auto/kimi-k3", "deepseek/deepseek-flash", "deepseek/deepseek-v4-pro"]);
        assert_eq!(models.iter().filter(|model| model.blocked).map(|model| model.id.as_str()).collect::<Vec<_>>(), ["deepseek/deepseek-v4-pro"]);
        assert_eq!(models[1].name, "deepseek/deepseek-flash");
        assert!(parse_models("<html>", &[]).is_err());
    }

    #[test]
    fn a_blocked_or_missing_model_cannot_be_launched() {
        crate::lang::set_for_thread(crate::lang::Lang::Zh);
        let detection = Detection {
            claude: Tool { path: Some("/bin/sh".into()), version: "1".into() },
            veriport: Tool { path: Some("/bin/sh".into()), version: "1".into() },
            plugin: Some("/tmp".into()),
            gateway: Gateway { reachable: true, ..Default::default() },
            blocked: vec!["deepseek-v4-pro".to_string()],
        };
        let mut config = Config { request: "用 Rust 重写 bwa".into(), ..Default::default() };
        assert!(config.problems(&detection).iter().any(|problem| problem.contains("选一个模型")));
        config.model = "deepseek/deepseek-v4-pro".into();
        assert!(config.problems(&detection).iter().any(|problem| problem.contains("已被排除")));
        config.model = "deepseek/deepseek-flash".into();
        assert!(config.problems(&detection).is_empty());
        config.subagent_model = "deepseek/deepseek-v4-pro".into();
        assert!(!config.problems(&detection).is_empty());
        // 用自己的登录时不需要网关，也可以不指定模型。
        let own = Config { request: "x".into(), gateway: String::new(), ..Default::default() };
        let offline = Detection { gateway: Gateway::default(), ..detection };
        assert!(own.problems(&offline).is_empty());
    }

    #[test]
    fn stream_lines_become_readable_activity() {
        crate::lang::set_for_thread(crate::lang::Lang::Zh);
        let tool = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"先看  画像"},{"type":"tool_use","name":"Bash","input":{"command":"veriport worth"}}]}}"#;
        assert_eq!(describe(tool).unwrap(), "监督者　先看 画像　｜　Bash：veriport worth");
        let sub = r#"{"type":"assistant","parent_tool_use_id":"toolu_1","message":{"content":[{"type":"tool_use","name":"Read","input":{"file_path":"specs/01.md"}}]}}"#;
        assert!(describe(sub).unwrap().starts_with("角色 Agent"));
        // 记录里有这次调度时，知道是哪个角色在说话；嵌套调度也一样。
        let delegate = r#"{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"toolu_1","name":"Agent","input":{"subagent_type":"veriport:profiler","description":"画像"}}]}}"#;
        let roles = roles_in(&format!("{delegate}\n{sub}"));
        assert_eq!(describe_as(delegate, &roles).unwrap().0, "main");
        let (who, text) = describe_as(sub, &roles).unwrap();
        assert_eq!(who, "profiler");
        assert!(text.starts_with("画像 Agent　Read"), "{text}");
        let done = r#"{"type":"result","is_error":false,"num_turns":12,"duration_ms":90000,"result":"满足契约"}"#;
        assert_eq!(describe(done).unwrap(), "结束，12 个回合，1.5 分钟：满足契约");
        assert!(describe(r#"{"type":"system","subtype":"init"}"#).is_none());
        let denied = r#"{"type":"system","subtype":"permission_denied","tool_name":"Bash","message":"requires approval: veriport --version"}"#;
        assert_eq!(describe(denied).unwrap(), "未获许可　Bash：requires approval: veriport --version");
        assert!(describe("not json").is_none());
    }
}
