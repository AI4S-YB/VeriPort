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
use std::process::Stdio;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use crate::attest::config_dir;
use crate::project::Project;
use crate::tuning::Tunings;

/// 运行记录放在工作目录下的这个子目录里。
pub const RUNS_DIR: &str = ".veriport-runs";
pub const DEFAULT_GATEWAY: &str = "http://127.0.0.1:3425";
/// 没有配置密钥时发给本地网关的占位值：Claude Code 要求有一个。
const PLACEHOLDER_KEY: &str = "local-gateway";
/// 权限模式。`acceptEdits`（试运行）：可以读写文件，运行命令仍要许可，无头模式下即被拒绝，
/// 所以流程会停在第一步；只用来确认模型、网关和插件都通。
/// `bypassPermissions`（正式运行）：命令不经确认直接运行；移植要构建和运行参考软件，需要这一档。
pub const PERMISSION_MODES: [&str; 2] = ["acceptEdits", "bypassPermissions"];

/// 干活的 Agent：`pi`（开源，默认）或 `claude`（Claude Code）。两者用同一套角色说明、入口技能和防护规则；
/// pi 这边由 `pi/veriport.ts` 扩展做防护和角色调度，Claude Code 那边由插件的 hook 和子 Agent 做。
pub const AGENTS: [&str; 2] = ["pi", "claude"];

/// 没有写明 Agent 的旧运行记录都是 Claude Code 跑的。
fn legacy_agent() -> String {
    AGENTS[1].to_string()
}

/// Agent 给人看的名字。
pub fn agent_label(agent: &str) -> &'static str {
    if agent == "pi" { "pi" } else { "Claude Code" }
}

/// pi 会话里允许用的工具；与 `pi/veriport.ts` 里的一致。
const PI_TOOLS: &str = "read,bash,edit,write,grep,find,ls,veriport_role";

/// pi 的 JSON 输出里不进运行记录的行：逐字增量，以及普通工具执行中的输出片段
/// （角色工具的片段要留着：那是角色 Agent 每一步在做什么）。
const PI_NOISE: &str = r#"^\{"type":"(message_update|message_start|turn_start|turn_end)"|^\{"type":"tool_execution_update","toolCallId":"[^"]*","toolName":"(bash|powershell|read|write|edit|grep|find|ls)""#;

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
    /// 能不能思考。`None`：服务方没有说。
    pub reasoning: Option<bool>,
    /// 服务方接受的思考档位，例如 low、high、max。
    pub reasoning_levels: Vec<String>,
    /// 上下文和单次输出的上限（token）。0：服务方没有说。
    pub context: u64,
    pub output: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Gateway {
    pub url: String,
    pub reachable: bool,
    /// 空表示服务方不提供模型列表（不少兼容接口如此），模型名要自己填。
    pub models: Vec<Model>,
    pub problem: String,
    /// 查询成功时用的认证方式。
    pub auth: Auth,
}

impl Gateway {
    /// 列表里的这个模型；没有列出的只知道名字。
    pub fn model(&self, id: &str) -> Model {
        self.models.iter().find(|model| model.id == id).cloned().unwrap_or_else(|| Model { id: id.to_string(), name: id.to_string(), ..Default::default() })
    }
}

#[derive(Debug, Clone, Default)]
pub struct Detection {
    /// pi（https://pi.dev），默认的 Agent。
    pub pi: Tool,
    pub claude: Tool,
    pub veriport: Tool,
    /// Rust 的 cargo：实现 Agent 要用它构建。
    pub cargo: Tool,
    /// git：项目的快照靠它，见 [`crate::history`]。
    pub git: Tool,
    /// 本地可选工具。远程执行机另行检测。
    pub host: crate::host::HostTools,
    /// 有没有 C 链接器（macOS 上是命令行开发者工具）。
    pub linker: bool,
    /// 默认评估方的位置；空表示还没有配置。
    pub evaluator: Option<String>,
    /// VeriPort 插件所在的目录（含 `.claude-plugin/plugin.json`）。
    pub plugin: Option<PathBuf>,
    pub gateway: Gateway,
    /// 用户排除的模型。
    pub blocked: Vec<String>,
}

/// 能用的最旧的 pi：启动参数和 `--no-extensions` 的含义都对照过这个版本的源码。
/// 用到更新的 pi 才有的参数或行为时，把它一起提高。
pub const PI_MINIMUM: [u32; 3] = [0, 99, 2];

/// `--version` 输出里的版本号，例如 `1.4.0`、`v1.4.0`、`1.13.0-beta.1`（后缀不看）。认不出来是 `None`。
fn version_numbers(text: &str) -> Option<[u32; 3]> {
    let core = text.trim().trim_start_matches('v').split(['-', '+', ' ']).next()?;
    let parts = core.split('.').map(|part| part.parse().ok()).collect::<Option<Vec<u32>>>()?;
    parts.try_into().ok()
}

impl Detection {
    /// 这个 Agent 的程序：pi 或 Claude Code。
    pub fn agent(&self, agent: &str) -> &Tool {
        if agent == "pi" { &self.pi } else { &self.claude }
    }

    /// 装了但太旧，用不了：说明现在是哪一版、怎样升级。版本号认不出来时不拦。
    pub fn too_old(&self, agent: &str) -> Option<String> {
        if agent != "pi" || self.pi.path.is_none() || version_numbers(&self.pi.version)? >= PI_MINIMUM {
            return None;
        }
        let needed = PI_MINIMUM.map(|part| part.to_string()).join(".");
        Some(tf!(
            "pi {} is too old, VeriPort needs {needed} or later: run `pi update`; if pi is a standalone program, download the new one from https://github.com/earendil-works/pi/releases/latest",
            "pi {} 太旧，VeriPort 需要 {needed} 或更新的版本：运行 `pi update`；如果装的是独立程序，到 https://github.com/earendil-works/pi/releases/latest 下载新版",
            self.pi.version.trim()
        ))
    }

    /// 还缺什么，缺了就启动不了。
    pub fn problems(&self, agent: &str, via_gateway: bool) -> Vec<String> {
        let mut problems = Vec::new();
        match agent {
            "pi" => {
                if self.pi.path.is_none() {
                    problems.push(
                        t!(
                            "pi command not found: install pi first (https://pi.dev), or run with --agent claude",
                            "没有找到 pi 命令：先安装 pi（https://pi.dev），或者用 --agent claude 运行"
                        )
                        .to_string(),
                    );
                }
                problems.extend(self.too_old(agent));
                if self.plugin.as_ref().is_some_and(|plugin| !plugin.join("pi").join("veriport.ts").is_file()) {
                    problems.push(
                        t!(
                            "the VeriPort plugin directory has no pi/veriport.ts: update VeriPort, or run with --agent claude",
                            "VeriPort 插件目录里没有 pi/veriport.ts：更新 VeriPort，或者用 --agent claude 运行"
                        )
                        .to_string(),
                    );
                }
            }
            "claude" => {
                if self.claude.path.is_none() {
                    problems.push(t!("claude command not found: install Claude Code first", "没有找到 claude 命令：先安装 Claude Code").to_string());
                }
            }
            other => problems.push(tf!("there is no agent {other}; the agents are {}", "没有 {other} 这个 Agent；可选的有 {}", AGENTS.join(" | "))),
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
        // 没有快照，几个小时的运行改坏了代码就退不回来，所以算启动的必要条件。
        if self.git.path.is_none() {
            problems.push(tf!(
                "git not found: VeriPort needs it to keep a history of the project that you can roll back to; {}",
                "没有找到 git：VeriPort 用它保存项目的历史版本，改坏了才能退回；{}",
                crate::history::how_to_install()
            ));
        }
        if via_gateway && !self.gateway.reachable {
            problems.push(tf!("cannot reach the model gateway {}: {}", "模型网关 {} 连不上：{}", self.gateway.url, self.gateway.problem));
        }
        problems
    }
}

impl Detection {
    /// 不妨碍启动，但缺了移植走不完的东西。
    pub fn warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.cargo.path.is_none() {
            warnings.push(t!("Rust is not installed: the port cannot be built", "没有安装 Rust：写出来的实现无法构建").to_string());
        }
        if !self.linker {
            warnings.push(t!("no C linker: Rust programs cannot be linked", "没有 C 链接器：Rust 程序无法链接").to_string());
        }
        if self.evaluator.is_none() {
            warnings.push(
                t!("Development can start. Configure the independent evaluator and holdout before submission to obtain a verified verdict.", "可以先开发。正式提交前请配置独立评估环境和留出数据，完成独立验证后才能确认满足契约。").to_string(),
            );
        }
        warnings
    }
}

/// 图形界面从 Finder 启动时 PATH 很短，所以除了 PATH 还看几个常见的安装位置。
pub(crate) fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect()).unwrap_or_default();
    if let Ok(exe) = std::env::current_exe() {
        dirs.extend(exe.parent().map(Path::to_path_buf));
    }
    if let Some(home) = std::env::home_dir() {
        for rel in [".local/bin", ".cargo/bin", ".claude/local", ".npm-global/bin"] {
            dirs.push(home.join(rel));
        }
    }
    #[cfg(unix)]
    dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"].map(PathBuf::from));
    // 界面替用户装的那一份排在最后：用户自己装过的优先。
    dirs.extend(crate::setup::managed_claude().parent().map(Path::to_path_buf));
    dirs
}

pub fn which(name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let file = format!("{name}.exe");
    #[cfg(windows)]
    let name = if Path::new(name).extension().is_none() { file.as_str() } else { name };
    #[cfg(windows)]
    if name == "veriport.exe" {
        // 优先使用与桌面版配套的托管程序。
        let sibling = std::env::current_exe().ok()?.with_file_name(name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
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
    let output = crate::shim::command(path).and_then(|mut command| Ok(command.arg("--version").stdin(Stdio::null()).output()?));
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stdout).lines().next().unwrap_or_default().trim().to_string(),
        Err(error) => tf!("cannot run: {error}", "无法运行：{error}"),
    }
}

fn tool(path: Option<PathBuf>) -> Tool {
    path.map(|path| Tool { version: version_of(&path), path: Some(path) }).unwrap_or_default()
}

fn git_tool() -> Tool {
    let path = crate::history::find_git();
    // A user-selected Git wrapper is not an npm shim. Keep the override and
    // make it visible instead of reporting a misleading Node.js error.
    if cfg!(windows) && path.as_deref().and_then(Path::extension).is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat")) {
        let warning = t!(
            "VERIPORT_GIT uses a batch script. If snapshots fail, select git.exe.",
            "VERIPORT_GIT 使用批处理脚本。若快照失败，请改用 git.exe。"
        );
        return Tool { path, version: warning.into() };
    }
    tool(path)
}

/// 插件目录：环境变量指定的，或者从本程序所在位置向上找（源码目录里构建出来的程序）。
pub fn plugin_dir() -> Option<PathBuf> {
    let has_plugin = |dir: &Path| dir.join(".claude-plugin/plugin.json").is_file();
    if let Some(dir) = std::env::var_os("VERIPORT_PLUGIN_DIR").map(PathBuf::from) {
        return has_plugin(&dir).then_some(dir);
    }
    let exe = std::env::current_exe().ok()?;
    #[cfg(unix)]
    let exe = exe.canonicalize().unwrap_or(exe);
    // macOS 的 VeriPort.app 里，程序在 Contents/MacOS，插件在 Contents/Resources。
    exe.ancestors().flat_map(|dir| [dir.to_path_buf(), dir.join("Resources")]).find(|dir| has_plugin(dir))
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
            let number = |keys: [&str; 2]| keys.iter().find_map(|key| item.get(*key)?.as_u64()).unwrap_or(0);
            let reasoning_levels: Vec<String> = item
                .get("reasoning_levels")
                .and_then(|levels| levels.as_array())
                .map(|levels| levels.iter().filter_map(|level| level.as_str().map(str::to_string)).collect())
                .unwrap_or_default();
            Some(Model {
                blocked: is_blocked(&id, blocked),
                reasoning: item.get("reasoning").and_then(|reasoning| reasoning.as_bool()),
                reasoning_levels,
                context: number(["context_window", "context_length"]),
                output: number(["max_output_tokens", "max_tokens"]),
                id,
                name,
            })
        })
        .collect();
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|a, b| a.id == b.id);
    Ok(models)
}

// ───────────────────────── 连接 ─────────────────────────

/// 密钥放在哪个请求头里。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Auth {
    /// `Authorization: Bearer`，多数网关和兼容服务。
    #[default]
    Bearer,
    /// `x-api-key`，Anthropic 自己的接口。
    ApiKey,
}

impl Auth {
    fn other(self) -> Auth {
        match self {
            Auth::Bearer => Auth::ApiKey,
            Auth::ApiKey => Auth::Bearer,
        }
    }
}

/// 界面里填的模型来源，存在 `<配置目录>/connection.json`，只有本人可读。
/// 各个工作目录共用；密钥不会写进工作目录里的运行记录。
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Connection {
    /// 空表示用自己的 Claude Code 登录。
    pub base_url: String,
    pub api_key: String,
    pub auth: Auth,
    pub model: String,
    pub subagent_model: String,
    pub role_models: BTreeMap<String, String>,
    pub summary_model: String,
    pub tuning: Tunings,
}

impl std::fmt::Debug for Connection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let key = if self.api_key.is_empty() { "" } else { "***" };
        f.debug_struct("Connection").field("base_url", &self.base_url).field("api_key", &key).field("auth", &self.auth).field("model", &self.model).finish()
    }
}

fn connection_path() -> PathBuf {
    config_dir().join("connection.json")
}

pub fn load_connection() -> Option<Connection> {
    serde_json::from_str(&fs::read_to_string(connection_path()).ok()?).ok()
}

pub fn save_connection(connection: &Connection) -> Result<()> {
    let path = connection_path();
    fs::create_dir_all(config_dir()).with_context(|| tf!("cannot create {}", "无法创建 {}", config_dir().display()))?;
    // 先写到一个只有本人可读的新文件，再换过去：密钥任何时候都不以宽松的权限出现在磁盘上。
    let staged = path.with_extension("new");
    let _ = fs::remove_file(&staged);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    std::io::Write::write_all(&mut options.open(&staged)?, (serde_json::to_string_pretty(connection)? + "\n").as_bytes())?;
    fs::rename(&staged, &path)?;
    Ok(())
}

/// 没有另外指定时用的模型来源地址：界面里存过的，否则是本地网关。
pub fn default_gateway() -> String {
    load_connection().map(|connection| connection.base_url).filter(|url| !url.is_empty()).unwrap_or_else(|| DEFAULT_GATEWAY.to_string())
}

/// 把用户填的地址整理成 Claude Code 要的样子：它自己会接上 `/v1/messages`。
pub fn normalize_base_url(text: &str) -> Result<String> {
    let mut url = text.trim().trim_end_matches('/');
    for suffix in ["/messages", "/models", "/v1"] {
        url = url.strip_suffix(suffix).unwrap_or(url).trim_end_matches('/');
    }
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    if rest.is_none_or(|rest| rest.is_empty()) || url.chars().any(|c| c.is_whitespace() || c.is_control() || c == '"' || c == '\\') {
        bail!("{}", t!("the base URL must start with https:// or http://", "Base URL 要以 https:// 或 http:// 开头"));
    }
    Ok(url.to_string())
}

/// 用明文 http 连另一台机器：密钥在路上谁都能看到。
pub fn sends_key_in_clear(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("http://") else { return false };
    let host = rest.split(['/', '?']).next().unwrap_or_default();
    let host = if host.starts_with('[') { host.split(']').next().unwrap_or_default() } else { host.split(':').next().unwrap_or_default() };
    !matches!(host, "127.0.0.1" | "localhost" | "[::1")
}

/// 连这个地址用的密钥和认证方式。存下来的密钥只交给与它一起保存的那个地址。
fn credentials(url: &str) -> (String, Auth) {
    let url = url.trim().trim_end_matches('/');
    let saved = load_connection().filter(|connection| connection.base_url.trim_end_matches('/') == url);
    let auth = saved.as_ref().map(|connection| connection.auth).unwrap_or_default();
    let key = std::env::var("VERIPORT_GATEWAY_KEY")
        .ok()
        .or_else(|| saved.map(|connection| connection.api_key))
        .filter(|key| !key.trim().is_empty())
        .unwrap_or_else(|| PLACEHOLDER_KEY.to_string());
    (key, auth)
}

/// 发一个请求，返回状态码和正文。密钥经标准输入交给 curl，不出现在进程列表里。
fn request(url: &str, key: &str, auth: Auth, body: Option<&str>, seconds: u32) -> Result<(u32, String), String> {
    use std::io::Write;
    let Some(curl) = which("curl") else {
        return Err(t!("curl not found, cannot query the gateway", "没有 curl，无法查询网关").to_string());
    };
    if key.chars().any(|c| c.is_control() || c == '"' || c == '\\') {
        return Err(t!("the API key contains characters that cannot be part of a key", "API Key 里有不该出现的字符").to_string());
    }
    let mut config = match auth {
        Auth::Bearer => format!("header = \"Authorization: Bearer {key}\"\n"),
        Auth::ApiKey => format!("header = \"x-api-key: {key}\"\n"),
    };
    config += "header = \"anthropic-version: 2023-06-01\"\n";
    if let Some(body) = body {
        // 正文也经标准输入：放在命令行里会出现在进程列表里，长了还会超过系统的上限。
        let escaped = body.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n").replace('\r', "\\r");
        config += &format!("header = \"content-type: application/json\"\ndata-binary = \"{escaped}\"\n");
    }
    let mut command = crate::background_command(curl);
    crate::host::inherit_proxy(&mut command);
    command.args(["-s", "-S", "--max-time", &seconds.to_string(), "-w", "\n%{http_code}", "-K", "-"]);
    let run = || -> std::io::Result<std::process::Output> {
        let mut child = command.arg(url).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(config.as_bytes())?;
        }
        child.wait_with_output()
    };
    let output = { run }().map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let (body, status) = text.rsplit_once('\n').unwrap_or(("", &text));
    Ok((status.trim().parse().unwrap_or(0), body.to_string()))
}

/// 依次用两种认证方式发请求，直到有一种不被拒绝。
fn request_either(url: &str, key: &str, auth: Auth, body: Option<&str>, seconds: u32) -> Result<(u32, String, Auth), String> {
    let (status, text) = request(url, key, auth, body, seconds)?;
    if !matches!(status, 401 | 403) || key == PLACEHOLDER_KEY {
        return Ok((status, text, auth));
    }
    match request(url, key, auth.other(), body, seconds) {
        Ok((other, answer)) if !matches!(other, 401 | 403) => Ok((other, answer, auth.other())),
        _ => Ok((status, text, auth)),
    }
}

/// 出错的返回里给人看的那句话。
fn error_message(status: u32, body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let message = ["/error/message", "/message", "/error"].iter().find_map(|pointer| value.pointer(pointer)?.as_str()).unwrap_or_default();
    let what = match status {
        401 | 403 => t!("the API key was rejected", "API Key 被拒绝"),
        404 => t!("nothing at this address", "这个地址上没有对应的接口"),
        429 => t!("rate limited or out of quota", "被限流，或者额度用完了"),
        500.. => t!("the service has an error", "服务方出错"),
        _ => t!("the request was refused", "请求被拒绝"),
    };
    if message.is_empty() { format!("{what} (HTTP {status})") } else { format!("{what} (HTTP {status}): {}", clip(message, 160)) }
}

pub fn probe_gateway(url: &str, blocked: &[String]) -> Gateway {
    let url = url.trim().trim_end_matches('/').to_string();
    let (key, auth) = credentials(&url);
    let mut gateway = Gateway { url: url.clone(), auth, ..Default::default() };
    match request_either(&format!("{url}/v1/models?limit=1000"), &key, auth, None, 8) {
        Ok((200, body, auth)) => match parse_models(&body, blocked) {
            Ok(models) => (gateway.reachable, gateway.models, gateway.auth) = (true, models, auth),
            Err(error) => gateway.problem = format!("{error:#}"),
        },
        // 接口在，只是不提供模型列表：可以用，模型名自己填。
        Ok((404 | 405 | 501, _, auth)) => {
            (gateway.reachable, gateway.auth) = (true, auth);
            gateway.problem = t!("the service does not list its models; type the model name", "服务方不提供模型列表，请自己填模型名").to_string();
        }
        Ok((status, body, _)) => gateway.problem = error_message(status, &body),
        Err(problem) => gateway.problem = problem,
    }
    gateway
}

/// 真的向模型发一句话（最多一个词的回答），确认地址、密钥和模型名都对。返回可用的认证方式。
pub fn test_model(url: &str, model: &str) -> Result<Auth> {
    let body = serde_json::json!({"model": model.trim(), "max_tokens": 1, "messages": [{"role": "user", "content": "hi"}]});
    Ok(message(url, &body, 60)?.1)
}

/// 模型的一次回答。
pub struct Answer {
    pub text: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// 问模型一句话，不带工具，不经过任何 Agent。
/// 会先思考的模型把思考也算在 `max_tokens` 里，要留得比回答本身宽。
pub fn ask(url: &str, model: &str, system: &str, text: &str, max_tokens: u32, seconds: u32) -> Result<Answer> {
    let body = serde_json::json!({"model": model.trim(), "max_tokens": max_tokens, "system": system, "messages": [{"role": "user", "content": text}]});
    let (value, _) = message(url, &body, seconds)?;
    let text = value["content"].as_array().into_iter().flatten().filter(|part| part["type"] == "text").filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n");
    if text.trim().is_empty() {
        bail!("{}", t!("the model answered without any text", "模型的回答里没有文字"));
    }
    let tokens = |key: &str| value["usage"][key].as_u64().unwrap_or(0);
    Ok(Answer { text, input_tokens: tokens("input_tokens"), output_tokens: tokens("output_tokens") })
}

/// 向 `/v1/messages` 发一次请求，返回回答和可用的认证方式。
fn message(url: &str, body: &serde_json::Value, seconds: u32) -> Result<(serde_json::Value, Auth)> {
    let url = normalize_base_url(url)?;
    let (key, auth) = credentials(&url);
    let (status, answer, auth) = request_either(&format!("{url}/v1/messages"), &key, auth, Some(&body.to_string()), seconds).map_err(|problem| anyhow::anyhow!(problem))?;
    let value: serde_json::Value = serde_json::from_str(&answer).unwrap_or_default();
    if status != 200 || value.get("error").is_some_and(|error| !error.is_null()) {
        bail!("{}", error_message(status, &answer));
    }
    if value.get("content").is_none() {
        bail!("{}", t!("the answer is not in the Anthropic Messages format", "返回的不是 Anthropic Messages 格式，这个地址可能只兼容 OpenAI 接口"));
    }
    Ok((value, auth))
}

pub fn detect(gateway: &str) -> Detection {
    let blocked = blocked_models();
    let linker = crate::setup::has_linker();
    Detection {
        // Windows 上 npm 和 pi 的安装脚本装出来的是 `pi.cmd`。
        pi: tool(crate::shim::find("pi")),
        claude: tool(which("claude")),
        veriport: tool(which("veriport")),
        cargo: tool(which("cargo")),
        git: git_tool(),
        host: crate::host::HostTools::detect(linker),
        linker,
        evaluator: crate::setup::evaluator_ready(),
        plugin: plugin_dir(),
        gateway: probe_gateway(gateway, &blocked),
        blocked,
    }
}

/// 用户自己的 Claude Code 登录了没有。问不出来时为空。
pub fn logged_in(claude: &Path) -> Option<bool> {
    let output = crate::background_command(claude).args(["auth", "status", "--json"]).stdin(Stdio::null()).output().ok()?;
    serde_json::from_slice::<serde_json::Value>(&output.stdout).ok()?.get("loggedIn")?.as_bool()
}

// ───────────────────────── 配置 ─────────────────────────

/// 可以各自选模型的七个角色，按它们在一次移植里出场的顺序。
pub const ROLES: [&str; 7] = ["profiler", "spec-writer", "validator", "implementer", "reviewer", "triager", "perf"];

/// 用 Claude 账号登录时可以选的模型别名。
pub const ALIASES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];

/// 各角色单独选了模型的运行里设为 1：hook 据此去掉主会话临时给角色指定的模型。
pub const ROLE_MODELS_ENV: &str = "VERIPORT_ROLE_MODELS";

/// 进度汇报在“模型”页里的名字：不是角色 Agent，只读记录、写进展，见 [`crate::narrate`]。
pub const NARRATOR: &str = "narrator";
/// [`Config::summary_model`] 填它表示不要进度汇报。
pub const NO_SUMMARY: &str = "off";

/// 契约要由研究者本人批准的运行里设为 1：hook 据此拦下 Agent 的 `veriport approve`。
pub const APPROVAL_ENV: &str = "VERIPORT_RESEARCHER_APPROVES";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 干活的 Agent，见 [`AGENTS`]。
    #[serde(default = "legacy_agent")]
    pub agent: String,
    /// 一句话，例如“用 Rust 重写 fastx_trimmer”。
    pub request: String,
    /// 主会话的模型。经网关时必填；用自己的登录时留空表示 Claude Code 的默认模型。
    pub model: String,
    /// 没有单独选模型的角色 Agent 用的模型；空表示与主会话相同。
    pub subagent_model: String,
    /// 单独选了模型的角色：[`ROLES`] 里的名字 → 模型。
    pub role_models: BTreeMap<String, String>,
    /// 写进度汇报的模型；空表示与主会话相同，[`NO_SUMMARY`] 表示不汇报。
    pub summary_model: String,
    /// 对各个模型的思考档位和上限的调整；没有列出的按自动。
    pub tuning: Tunings,
    /// 模型网关的地址；空表示用用户自己的 Claude Code 登录和配置。
    pub gateway: String,
    pub permission_mode: String,
    /// 时间上限，小时；0 表示不限。到时间进程被结束。
    pub max_hours: f64,
    /// 一次角色调用的时间上限，分钟；0 表示不限。见 [`crate::effort::overdue`]。
    pub role_minutes: u32,
    /// 运行带界面的 Claude Code，在“终端”页里看和操作；否则在后台无界面地运行，只留逐条记录。
    pub terminal: bool,
    /// 契约写好后停下，等研究者本人批准；否则由 Agent 批准后接着做。
    pub confirm_contract: bool,
    /// 同时做几个里程碑，至少 1；见 [`crate::branches`]。
    pub parallel: usize,
    /// 接着哪一次运行做下一轮（运行编号）；空表示从头开始。见 [`crate::retro`]。
    #[serde(skip_serializing_if = "String::is_empty")]
    pub after: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            agent: AGENTS[0].to_string(),
            request: String::new(),
            model: String::new(),
            subagent_model: String::new(),
            role_models: BTreeMap::new(),
            summary_model: String::new(),
            tuning: Tunings::new(),
            gateway: DEFAULT_GATEWAY.to_string(),
            permission_mode: PERMISSION_MODES[0].to_string(),
            max_hours: 3.0,
            role_minutes: crate::effort::ROLE_MINUTES,
            terminal: false,
            confirm_contract: false,
            parallel: crate::branches::DEFAULT_PARALLEL,
            after: String::new(),
        }
    }
}

impl Config {
    pub fn via_gateway(&self) -> bool {
        !self.gateway.trim().is_empty()
    }

    /// 这个角色实际用的模型；空表示 Claude Code 的默认模型。
    pub fn model_of(&self, role: &str) -> &str {
        let own = self.role_models.get(role).map(String::as_str).unwrap_or_default();
        [own, &self.subagent_model, &self.model].into_iter().find(|model| !model.is_empty()).unwrap_or_default()
    }

    /// 进度汇报用的模型；不汇报时为空。用 Agent 自己的登录时没有可以直接调用的接口，也不汇报。
    pub fn narrator_model(&self) -> Option<&str> {
        let model = if self.summary_model.is_empty() { &self.model } else { &self.summary_model };
        Some(model.as_str()).filter(|model| self.via_gateway() && !model.is_empty() && *model != NO_SUMMARY)
    }

    /// 换了模型服务：选过的汇报模型不一定还有。“不汇报”是用户的选择，留着。
    pub fn forget_summary_model(&mut self) {
        if self.summary_model != NO_SUMMARY {
            self.summary_model.clear();
        }
    }

    /// 选定主会话（`role` 为空）或某个角色的模型；角色选空表示同主会话。
    pub fn pick(&mut self, role: Option<&str>, model: String) {
        let Some(role) = role else {
            self.model = model;
            return;
        };
        if role == NARRATOR {
            self.summary_model = model;
            return;
        }
        // 旧的“全部角色”设置先摊到每个角色上，改其中一个才不会牵动别的。
        if !self.subagent_model.is_empty() {
            let shared = std::mem::take(&mut self.subagent_model);
            for role in ROLES {
                self.role_models.entry(role.to_string()).or_insert_with(|| shared.clone());
            }
        }
        if model.is_empty() {
            self.role_models.remove(role);
        } else {
            self.role_models.insert(role.to_string(), model);
        }
    }

    /// 现在能不能启动；不能的话是为什么。
    pub fn problems(&self, detection: &Detection) -> Vec<String> {
        let mut problems = detection.problems(&self.agent, self.via_gateway());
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
        for role in self.role_models.keys().filter(|role| !ROLES.contains(&role.as_str())) {
            problems.push(tf!("there is no role {role}; the roles are {}", "没有 {role} 这个角色；角色有 {}", ROLES.join(", ")));
        }
        let mut models: Vec<&String> = [&self.model, &self.subagent_model, &self.summary_model].into_iter().chain(self.role_models.values()).collect();
        models.sort();
        models.dedup();
        for model in models {
            if !model.is_empty() && is_blocked(model, &detection.blocked) {
                problems.push(tf!("model {model} is excluded (blocked_models)", "模型 {model} 已被排除（blocked_models）"));
            }
        }
        problems.extend(self.tuning_problems(detection));
        if self.parallel == 0 {
            problems.push(t!("at least one milestone has to be worked on at a time", "同时做的里程碑至少是 1 个").to_string());
        }
        if !PERMISSION_MODES.contains(&self.permission_mode.as_str()) {
            problems.push(tf!("the permission mode must be {}", "权限模式只能是 {}", PERMISSION_MODES.join(" | ")));
        }
        problems
    }
}

/// 上一次用的配置，记在工作目录里，下次打开界面时带出来。模型来源以界面里存下的为准：
/// 它对所有工作目录有效，换过之后旧目录里记着的地址和模型就不再用了。
pub fn load_config(workdir: &Path) -> Config {
    let text = fs::read_to_string(workdir.join(RUNS_DIR).join("last.json")).ok();
    let mut last: Option<Config> = text.as_deref().and_then(|text| serde_json::from_str(text).ok());
    // 没有写明 Agent 的旧设置按现在的默认来（运行记录则不同：旧的运行确实是 Claude Code 做的）。
    let named = text.as_deref().and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok()).is_some_and(|value| value.get("agent").is_some());
    if let Some(last) = last.as_mut().filter(|_| !named) {
        last.agent = AGENTS[0].to_string();
    }
    let mut config = last.clone().unwrap_or_default();
    if let Some(saved) = load_connection() {
        // 模型的设置跟着模型走，不分工作目录。
        config.tuning = saved.tuning;
        if last.is_none() || config.gateway.trim_end_matches('/') != saved.base_url {
            (config.gateway, config.model, config.subagent_model) = (saved.base_url, saved.model, saved.subagent_model);
            config.role_models = saved.role_models;
            config.summary_model = saved.summary_model;
        }
    }
    config
}

fn save_config(workdir: &Path, config: &Config) -> Result<()> {
    let dir = workdir.join(RUNS_DIR);
    fs::create_dir_all(&dir)?;
    // 接着哪一轮做只对这一次启动有效，不带到下一个任务。
    let config = Config { after: String::new(), ..config.clone() };
    fs::write(dir.join("last.json"), serde_json::to_string_pretty(&config)? + "\n")?;
    Ok(())
}

/// 给这次运行单独准备一份插件，在七个角色的定义里写上各自的模型。
///
/// 环境变量 `CLAUDE_CODE_SUBAGENT_MODEL` 只能给所有角色同一个模型；角色定义里的 `model` 才能分开，
/// 而且可以写任意完整的模型名。副本放在配置目录，不放在模型干活的工作目录里。
fn plugin_with_models(plugin: &Path, config: &Config, id: &str) -> Result<PathBuf> {
    let copy = config_dir().join("plugins").join(id);
    for part in [".claude-plugin", "agents", "skills", "hooks", "scripts"] {
        if plugin.join(part).is_dir() {
            copy_dir(&plugin.join(part), &copy.join(part))?;
        }
    }
    for role in ROLES {
        let path = copy.join("agents").join(format!("{role}.md"));
        let text = fs::read_to_string(&path).with_context(|| tf!("the plugin has no definition of the role {role}", "插件里没有角色 {role} 的定义"))?;
        let model = config.model_of(role);
        if model.is_empty() {
            continue;
        }
        let Some(rest) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else {
            bail!("{}", tf!("cannot set the model of the role {role}: {} has no frontmatter", "无法设置角色 {role} 的模型：{} 没有文件头", path.display()));
        };
        // JSON 字符串也是合法的 YAML：模型名里有什么字符都不会破坏文件头。
        fs::write(&path, format!("---\nmodel: {}\n{rest}", serde_json::to_string(model)?))?;
    }
    Ok(copy)
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

// ───────────────────────── 启动 ─────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub config: Config,
    pub workdir: PathBuf,
    pub pid: u32,
    /// Windows 会复用 PID。只连接创建时间也相符的托管进程。
    #[cfg(windows)]
    #[serde(default)]
    pub created: u64,
    pub started_at: String,
    /// 逐条消息（stream-json）。
    pub log: PathBuf,
    pub errors: PathBuf,
    /// 进程结束时写下退出码的文件。
    pub exit: PathBuf,
    /// 带界面的运行才有：它的画面和会话记录在哪里。
    #[serde(default)]
    pub session: Option<Session>,
}

/// 一次带界面的运行。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    /// 会话编号，启动时指定。
    pub id: String,
    /// 这次运行用的 Claude Code 配置目录，会话记录在它下面。
    pub home: PathBuf,
    /// 屏幕记录和送按键的管道，见 [`crate::tty`]。
    pub screen: PathBuf,
    pub keys: PathBuf,
}

/// 随机的会话编号（UUID 第 4 版）。
fn session_id() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]))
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
    let _lease=crate::hosted::server_lease()?;
    crate::environment::require_scheduler(workdir)?;
    if !config.after.is_empty() {
        if let Some(root) = crate::owners::projects_of_runs(workdir).get(&config.after) {
            crate::environment::require_scheduler(root)?;
            let project = crate::Project { root: root.clone() };
            crate::storage::verify_owner(&project)?;
            crate::lock::require_intact(&project)?;
        }
    }
    launch(workdir, config, detection, None)
}

fn session_home(workdir: &Path, config: &Config) -> PathBuf {
    if config.via_gateway() { workdir.join(RUNS_DIR).join("claude-config").join(slug(&config.model)) } else { claude_home() }
}

/// 这次用的配置目录。经网关时是工作目录下单独的一份，pi 和 Claude Code 各用各的。
fn agent_home(workdir: &Path, config: &Config) -> PathBuf {
    if config.agent == "pi" && config.via_gateway() { workdir.join(RUNS_DIR).join("pi-config").join(slug(&config.model)) } else { session_home(workdir, config) }
}

/// 继续指定会话。锁只覆盖复查和启动，之后以新运行的进程状态为准。
pub fn resume(workdir: &Path, previous: &Run, detection: &Detection) -> Result<Run> {
    let _lease=crate::hosted::server_lease()?;
    crate::environment::require_scheduler(workdir)?;
    if let Some(root) = previous.project() {
        crate::environment::require_scheduler(&root)?;
        let project = crate::Project { root };
        crate::storage::verify_owner(&project)?;
        crate::lock::require_intact(&project)?;
    }
    if previous.config.agent == "pi" {
        return resume_pi(workdir, previous, detection);
    }
    let session = previous.session.as_ref().context(t!("This run has no interactive session.", "这次运行没有交互会话。"))?;
    let config = &previous.config;
    let id = &session.id;
    if !config.terminal || id.len() != 36 || !id.bytes().enumerate().all(|(i, b)| {
        if matches!(i, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() }
    }) {
        bail!("{}", t!("Invalid session ID.", "会话编号无效。"));
    }
    if config.via_gateway() && config.gateway.trim_end_matches('/') != detection.gateway.url.trim_end_matches('/') {
        bail!("{}", t!("Reconnect to the task's original gateway on Models first.", "请先在“模型”页重新连接任务原来的网关。"));
    }
    if workdir.canonicalize()? != previous.workdir.canonicalize()? || session_home(&previous.workdir, config) != session.home {
        bail!("{}", t!("The working directory or Claude profile has changed.", "工作目录或 Claude 配置目录已改变，无法恢复原会话。"));
    }
    let lock = fs::File::options().create(true).truncate(false).read(true).write(true).open(workdir.join(RUNS_DIR).join("resume.lock"))?;
    lock.try_lock().context(t!("Another window is resuming a task. Try again shortly.", "其他窗口正在恢复任务，请稍后重试。"))?;
    let mut found = false;
    for run in list(workdir) {
        if run.session.as_ref().is_some_and(|s| s.id == *id) {
            if run.state() == State::Running {
                bail!("{}", t!("This task is already running.", "这个任务已在运行。"));
            }
            if !found && run.id != previous.id {
                bail!("{}", t!("A newer run exists. Open the latest task.", "任务已有更新，请打开最新记录。"));
            }
            found = true;
        }
    }
    if !found || !previous.session_log().and_then(|path| fs::metadata(path).ok()).is_some_and(|meta| meta.len() > 0) {
        bail!("{}", t!("The saved conversation is unavailable. No new task was started.", "找不到原会话记录，未启动新任务。"));
    }
    launch(&previous.workdir, config, detection, Some(id))
}

/// 接着 pi 的原会话往下做：`pi --session <编号>` 载入原来的对话，时间上限重新计时。
fn resume_pi(workdir: &Path, previous: &Run, detection: &Detection) -> Result<Run> {
    let config = &previous.config;
    let id = previous.pi_session().context(t!("The saved conversation is unavailable. No new task was started.", "找不到原会话记录，未启动新任务。"))?;
    if config.via_gateway() && config.gateway.trim_end_matches('/') != detection.gateway.url.trim_end_matches('/') {
        bail!("{}", t!("Reconnect to the task's original gateway on Models first.", "请先在“模型”页重新连接任务原来的网关。"));
    }
    if workdir.canonicalize()? != previous.workdir.canonicalize()? {
        bail!("{}", t!("The working directory has changed.", "工作目录已改变，无法恢复原会话。"));
    }
    let lock = fs::File::options().create(true).truncate(false).read(true).write(true).open(workdir.join(RUNS_DIR).join("resume.lock"))?;
    lock.try_lock().context(t!("Another window is resuming a task. Try again shortly.", "其他窗口正在恢复任务，请稍后重试。"))?;
    // 最新的在前：同一条会话已经有更新的运行时，从那一次接着做。
    if let Some(run) = list(workdir).into_iter().find(|run| run.pi_session().as_deref() == Some(id.as_str())) {
        if run.state() == State::Running {
            bail!("{}", t!("This task is already running.", "这个任务已在运行。"));
        }
        if run.id != previous.id {
            bail!("{}", t!("A newer run exists. Open the latest task.", "任务已有更新，请打开最新记录。"));
        }
    }
    launch(&previous.workdir, config, detection, Some(&id))
}

fn launch(workdir: &Path, config: &Config, detection: &Detection, resume: Option<&str>) -> Result<Run> {
    let problems = config.problems(detection);
    if !problems.is_empty() {
        bail!("{}", problems.join(t!("; ", "；")));
    }
    let with_pi = config.agent == "pi";
    // 下面叫 `claude` 的是这次运行的 Agent 程序：pi 或 Claude Code。
    let agent = if with_pi { &detection.pi.path } else { &detection.claude.path };
    let (Some(claude), Some(veriport), Some(plugin)) = (agent, &detection.veriport.path, &detection.plugin) else {
        bail!("{}", t!("the detection result is incomplete", "检测结果不完整"));
    };
    // 命令行的开头：程序本身，或者 `node.exe <入口>`。
    let program: Vec<String> = crate::shim::command_line(claude)?.into_iter().map(|part| part.to_string_lossy().into_owned()).collect();
    fs::create_dir_all(workdir).with_context(|| tf!("cannot create {}", "无法创建 {}", workdir.display()))?;
    #[cfg(not(windows))]
    let workdir = workdir.canonicalize()?;
    // 避免给 Git Bash 和插件传入 Windows 扩展路径前缀。
    #[cfg(windows)]
    let workdir = std::path::absolute(workdir)?;
    let runs = workdir.join(RUNS_DIR);
    fs::create_dir_all(&runs)?;
    if resume.is_none() {
        save_config(&workdir, config)?;
    }

    let stamp = chrono::Local::now();
    let id = format!("{}-{}", stamp.format("%Y%m%d-%H%M%S%6f"), slug(&config.model));
    let (log, errors, exit) = (runs.join(format!("{id}.jsonl")), runs.join(format!("{id}.err")), runs.join(format!("{id}.exit")));

    // 新的一轮带着上一轮的交接；接着原来的对话做时不用，它自己都记得。
    let from_before = if resume.is_none() && !config.after.is_empty() { crate::retro::pass_on(&workdir, &runs, &config.after, &id)? } else { String::new() };

    // pi 的角色模型经环境变量交给扩展，不需要改写角色定义。
    let per_role = !with_pi && config.role_models.values().any(|model| !model.is_empty());
    let plugin = if per_role { plugin_with_models(plugin, config, &id)? } else { plugin.clone() };

    // 包一层 sh，做三件事：
    // - 滤掉“思考进度”事件（pi 那边是逐字增量）。它们占原始输出的九成（实测 30 秒 1.2 MB），几小时的运行会写满磁盘；
    // - 时间上限；
    // - 结束时写下退出码。
    // 整个进程组一起结束：`stop` 向进程组发信号，这里的 trap 负责善后。
    #[cfg(not(windows))]
    let script = r#"
part="$VERIPORT_RUN_EXIT.part"
( "$@"; echo $? > "$part" ) | grep --line-buffered -v -E "$VERIPORT_RUN_FILTER" > "$VERIPORT_RUN_LOG" &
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
    #[cfg(not(windows))]
    let script = script.replace("到达时间上限，已停止", t!("time limit reached, stopped", "到达时间上限，已停止"));
    let seconds = (config.max_hours.max(0.0) * 3600.0) as u64;
    let home = session_home(&workdir, config);
    // pi 没有要人逐条确认的界面：它总是无界面运行，活动从逐条记录里读。
    let session = match config.terminal && !with_pi && cfg!(any(unix, windows)) {
        true => Some(Session {
            id: match resume { Some(id) => id.to_string(), None => session_id()? },
            home: home.clone(), screen: runs.join(format!("{id}.screen")), keys: runs.join(format!("{id}.keys")),
        }),
        false => None,
    };
    let home = if with_pi { agent_home(&workdir, config) } else { home };
    let mut arguments = vec![if with_pi && resume.is_none() {
        // 入口技能经 --skill 载入，/skill:port 强制使用它。
        format!("/skill:port {}{from_before}", config.request.trim())
    } else if resume.is_some() {
        t!("Continue the interrupted VeriPort task in this conversation. Check the existing project, veriport/ledger.md and veriport status first. Keep all pending approval and decision requirements.",
           "继续本会话中中断的 VeriPort 任务。先核对已有项目、veriport/ledger.md 和 veriport status，从上次进度接着做，保留所有待审批和待决定事项。").to_string()
    } else {
        format!("/veriport:port {}{from_before}", config.request.trim())
    }];
    let text = |path: PathBuf| path.to_string_lossy().into_owned();
    let host_guide = detection.host.guide(&workdir);
    if with_pi {
        // 只载入 VeriPort 自己的扩展和入口技能：用户平时装的扩展、技能、MCP 和项目里的配置都不带进来，
        // 这样每一次工具调用都经过 `veriport guard`。
        // `--no-extensions` 连 pi 内置的 MCP 扩展一起关掉。不要再加 `--no-mcp`：1.0.4 之前的 pi 不认识它，会直接退出。
        arguments.extend(["--no-extensions", "--extension"].map(String::from));
        arguments.push(text(plugin.join("pi").join("veriport.ts")));
        arguments.extend(["--no-skills", "--skill"].map(String::from));
        arguments.push(text(plugin.join("skills").join("port")));
        arguments.extend(["--no-prompt-templates", "--no-themes", "--no-approve", "--offline"].map(String::from));
        arguments.extend(["--tools".to_string(), PI_TOOLS.to_string(), "--session-dir".to_string(), text(runs.join("pi-sessions"))]);
        arguments.extend(["--append-system-prompt".to_string(), text(plugin.join("pi").join("supervisor.md"))]);
        if config.via_gateway() {
            arguments.extend(["--provider", "veriport"].map(String::from));
        }
        if let Some(id) = resume {
            arguments.extend(["--session".to_string(), id.to_string()]);
        }
    }
    if !config.model.is_empty() {
        arguments.extend(["--model".to_string(), config.model.clone()]);
        if config.tunable() {
            arguments.extend(["--thinking".to_string(), config.effective(detection, &config.model).thinking]);
        }
    }
    if !with_pi {
        arguments.extend(["--plugin-dir".to_string(), text(plugin.clone()), "--permission-mode".to_string(), config.permission_mode.clone()]);
        arguments.extend(["--append-system-prompt".to_string(), host_guide.clone()]);
    }
    // 无界面运行时两种 Agent 各自的参数：逐条输出 JSON。
    let headless: &[&str] = if with_pi { &["--mode", "json"] } else { &["--output-format", "stream-json", "--verbose"] };
    let host = |command, screen, keys| -> Result<std::process::Command> {
        let job = crate::tty::Job { command, screen, keys, exit: exit.clone(), seconds };
        let mut command = crate::background_command(veriport);
        command.arg("tty-host").env(crate::tty::JOB_ENV, serde_json::to_string(&job)?);
        Ok(command)
    };
    let mut command = match &session {
        Some(session) => {
            arguments.splice(0..0, program);
            let flag = if resume.is_some() { "--resume" } else { "--session-id" };
            arguments.extend([flag.to_string(), session.id.clone()]);
            host(arguments, session.screen.clone(), session.keys.clone())?
        }
        #[cfg(windows)]
        None => {
            arguments.splice(0..0, program.into_iter().chain(["-p".to_string()]));
            arguments.extend(headless.iter().map(|flag| flag.to_string()));
            host(arguments, log.clone(), PathBuf::new())?
        }
        // pi 由 `veriport drive` 经 RPC 驱动：做完照样退出，中途能收到研究者的话，逐字输出另存一个小文件。
        #[cfg(not(windows))]
        None if with_pi => {
            let prompt = arguments.remove(0);
            let mut pi = program;
            pi.extend(arguments);
            pi.extend(["--mode", "rpc"].map(String::from));
            let job = crate::drive::Job { command: pi, prompt, live: log.with_extension("live"), inbox: log.with_extension("inbox") };
            let mut command = crate::background_command("sh");
            command.arg("-c").arg(script).arg("veriport-run").arg(veriport).arg("drive");
            command.env(crate::drive::JOB_ENV, serde_json::to_string(&job)?);
            command
        }
        #[cfg(not(windows))]
        None => {
            let mut command = crate::background_command("sh");
            command.arg("-c").arg(script).arg("veriport-run").args(program).arg("-p").args(arguments);
            command.args(headless);
            command
        }
    };
    #[cfg(windows)]
    if session.is_some() {
        command.env("TERM", "xterm-256color").env("COLORTERM", "truecolor");
    }
    command.current_dir(&workdir);

    // Agent 的提示词引用的是英文输出：不管启动它的人在终端里用什么语言，这次会话里 veriport 都说英文。
    // 报告的语言是项目自己的设置，不受影响。
    command.env(crate::lang::ENV, "en");
    command.env(crate::events::RUN_ENV, &id);
    command.env("VERIPORT_RUN_SECONDS", seconds.to_string());
    command.env("VERIPORT_RUN_EXIT", &exit);
    command.env("VERIPORT_RUN_LOG", &log);
    command.env("VERIPORT_RUN_FILTER", if with_pi { PI_NOISE } else { r#""subtype":"thinking_tokens""# });
    command.env(crate::branches::PARALLEL_ENV, config.parallel.to_string());
    command.env(crate::effort::ROLE_MINUTES_ENV, config.role_minutes.to_string());
    command.env(APPROVAL_ENV, if config.confirm_contract { "1" } else { "0" });
    agent_environment(&mut command, config, detection, &plugin, &home)?;
    if with_pi {
        command.env("VERIPORT_HOST_GUIDE", host_guide);
        command.env("VERIPORT_PI_SESSION_DIR", runs.join("pi-sessions"));
    } else if config.via_gateway() {
        let state = home.join(".claude.json");
        if session.is_some() && !state.exists() {
            // 这个目录是新的，Claude Code 会先让人选配色。终端页是深色的，直接选好；
            // 是否信任工作目录、是否接受不经确认运行命令，仍由它当面问用户。
            fs::write(&state, "{\"hasCompletedOnboarding\":true,\"theme\":\"dark\"}\n")?;
        }
    }
    if per_role {
        // 旧版 Claude Code 里这个变量压过角色定义；各个角色都已写明，不再需要它。
        command.env_remove("CLAUDE_CODE_SUBAGENT_MODEL").env_remove("CLAUDE_CODE_SUBAGENT_MODEL_FORCE");
        command.env(ROLE_MODELS_ENV, "1");
    }
    fs::File::create(&log)?;
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(fs::File::create(&errors)?);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let child = command.spawn().context(if with_pi { t!("cannot start pi", "无法启动 pi") } else { t!("cannot start Claude Code", "无法启动 Claude Code") })?;
    let run = Run {
        id: id.clone(),
        config: config.clone(),
        workdir,
        pid: child.id(),
        #[cfg(windows)]
        created: crate::tty::windows::created(&child)?,
        started_at: stamp.to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        log,
        errors,
        exit,
        session,
    };
    let record = runs.join(format!("{id}.run.json"));
    fs::write(&record, serde_json::to_string_pretty(&run)? + "\n")?;
    if let Some(model) = config.narrator_model() {
        narrate(veriport, &record, model);
    }
    // 不等它结束：句柄丢掉后进程继续运行，由托管进程写下退出码。
    drop(child);
    Ok(run)
}

/// 交给 Agent 进程的环境：去哪里找命令、用哪个模型来源。一次运行和一次追问（[`reader`]）共用。
/// 只对这一个进程生效。
fn agent_environment(command: &mut std::process::Command, config: &Config, detection: &Detection, plugin: &Path, home: &Path) -> Result<()> {
    let with_pi = config.agent == "pi";
    let agent = &detection.agent(&config.agent).path;
    let (Some(claude), Some(veriport)) = (agent, &detection.veriport.path) else {
        bail!("{}", t!("the detection result is incomplete", "检测结果不完整"));
    };
    // hook 要能找到 veriport 和 claude。
    let mut path: Vec<PathBuf> = [veriport, claude].iter().filter_map(|tool| tool.parent().map(Path::to_path_buf)).collect();
    path.extend(std::env::var_os("PATH").map(|path| std::env::split_paths(&path).collect::<Vec<_>>()).unwrap_or_default());
    // 实现 Agent 要用 cargo；界面从 Finder 启动时它不在 PATH 里。
    path.extend(detection.cargo.path.as_deref().and_then(Path::parent).map(Path::to_path_buf));
    for dir in detection.host.paths().chain(detection.git.path.as_deref().and_then(Path::parent)) {
        if dir.is_absolute() && !path.iter().any(|item| item == dir) {
            path.push(dir.to_path_buf());
        }
    }
    #[cfg(unix)]
    path.extend(["/usr/bin", "/bin", "/usr/sbin", "/sbin", "/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    command.env("PATH", std::env::join_paths(path)?);
    crate::host::inherit_proxy(command);
    if with_pi {
        command.env("VERIPORT_PLUGIN_DIR", plugin).env("VERIPORT_BIN", veriport);
        command.env("PI_SKIP_VERSION_CHECK", "1").env("PI_TELEMETRY", "0");
        // 主会话在环境里没有角色；继承来的值会让它被当成某个角色。
        command.env_remove("VERIPORT_ROLE");
        let roles: BTreeMap<&str, &str> = ROLES.iter().map(|role| (*role, config.model_of(role))).filter(|(_, model)| !model.is_empty()).collect();
        command.env("VERIPORT_PI_MODEL", &config.model).env("VERIPORT_PI_ROLE_MODELS", serde_json::to_string(&roles)?);
        // pi 没有“先问再做”的模式：试运行里由扩展拦下 veriport 以外的命令。
        command.env("VERIPORT_PI_NO_COMMANDS", if config.permission_mode == "bypassPermissions" { "0" } else { "1" });
        if config.via_gateway() {
            // 只对这一个进程生效：独立的配置目录，用户平时的 pi 登录、设置和扩展不会被带进来，也不会被改动。
            fs::create_dir_all(home)?;
            let (key, _) = credentials(&config.gateway);
            let models: Vec<serde_json::Value> = config.models_used().into_iter().map(|id| detection.gateway.model(id).for_pi(&config.tuning_of(id))).collect();
            command
                .env("PI_CODING_AGENT_DIR", home)
                .env("VERIPORT_PI_BASE_URL", config.gateway.trim_end_matches('/'))
                .env("VERIPORT_PI_API_KEY", key)
                .env("VERIPORT_PI_AUTH", match detection.gateway.auth { Auth::Bearer => "bearer", Auth::ApiKey => "api-key" })
                .env("VERIPORT_PI_MODELS", serde_json::to_string(&models)?);
        } else {
            for name in ["VERIPORT_PI_BASE_URL", "VERIPORT_PI_API_KEY", "VERIPORT_PI_AUTH", "VERIPORT_PI_MODELS"] {
                command.env_remove(name);
            }
        }
    } else if config.via_gateway() {
        // 只对这一个进程生效：独立的配置目录，用户平时的登录、设置和插件不会被带进来，也不会被改动。
        fs::create_dir_all(home)?;
        let subagent = if config.subagent_model.is_empty() { &config.model } else { &config.subagent_model };
        let (key, _) = credentials(&config.gateway);
        let (used, unused) = match detection.gateway.auth {
            Auth::Bearer => ("ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"),
            Auth::ApiKey => ("ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"),
        };
        command
            .env("CLAUDE_CONFIG_DIR", home)
            .env("ANTHROPIC_BASE_URL", config.gateway.trim_end_matches('/'))
            .env(used, key)
            .env_remove(unused)
            .env("ANTHROPIC_MODEL", &config.model)
            .env("ANTHROPIC_DEFAULT_HAIKU_MODEL", &config.model)
            .env("ANTHROPIC_SMALL_FAST_MODEL", &config.model)
            // 模型有时按别名指定子 Agent 的模型；别名也落到这个网关有的模型上。
            .env("ANTHROPIC_DEFAULT_SONNET_MODEL", &config.model)
            .env("ANTHROPIC_DEFAULT_OPUS_MODEL", &config.model)
            .env("CLAUDE_CODE_SUBAGENT_MODEL", subagent)
            .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1");
    } else if !config.subagent_model.is_empty() {
        command.env("CLAUDE_CODE_SUBAGENT_MODEL", &config.subagent_model);
    }
    if !with_pi && *claude == crate::setup::managed_claude() {
        // 这一份由 VeriPort 更新，运行中途不自己下载新版本。
        command.env("DISABLE_AUTOUPDATER", "1");
    }
    Ok(())
}

/// 启动一个只读的 Agent 要用的命令：只有读文件和搜索的工具，回答完一个问题就退出，逐条 JSON 写到标准输出。
/// 不留会话。每一次读都经过 `veriport guard`，按 [`crate::guard::INQUIRER`] 这个角色判断。
pub(crate) fn reader(workdir: &Path, project: &Path, config: &Config, detection: &Detection, system: &str, prompt: &str) -> Result<std::process::Command> {
    let with_pi = config.agent == "pi";
    let (Some(agent), Some(plugin)) = (&detection.agent(&config.agent).path, &detection.plugin) else {
        bail!("{}", t!("the detection result is incomplete", "检测结果不完整"));
    };
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let mut arguments: Vec<String> = if with_pi {
        let mut arguments: Vec<String> = ["-p", "--mode", "json", "--no-extensions", "--extension"].map(String::from).into();
        arguments.push(text(&plugin.join("pi").join("veriport.ts")));
        arguments.extend(["--no-skills", "--no-prompt-templates", "--no-themes", "--no-approve", "--offline", "--no-session", "--tools", "read,grep,find,ls"].map(String::from));
        if config.via_gateway() {
            arguments.extend(["--provider", "veriport"].map(String::from));
        }
        arguments
    } else {
        // `--add-dir`、`--tools` 这些能跟多个值，后面必须接着另一个参数，不能直接接问题。
        let mut arguments: Vec<String> = ["-p", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--strict-mcp-config", "--disable-slash-commands"].map(String::from).into();
        arguments.extend(["--tools", "Read,Grep,Glob", "--allowedTools", "Read,Grep,Glob", "--add-dir"].map(String::from));
        arguments.extend([text(workdir), "--plugin-dir".to_string(), text(plugin)]);
        arguments
    };
    if !config.model.is_empty() {
        arguments.extend(["--model".to_string(), config.model.clone()]);
        if config.tunable() {
            arguments.extend(["--thinking".to_string(), config.effective(detection, &config.model).thinking]);
        }
    }
    arguments.extend(["--append-system-prompt".to_string(), system.to_string(), prompt.to_string()]);
    let mut command = crate::shim::command(agent)?;
    command.args(arguments).current_dir(project);
    agent_environment(&mut command, config, detection, plugin, &agent_home(workdir, config))?;
    command.env(crate::lang::ENV, "en").env("VERIPORT_ROLE", crate::guard::INQUIRER).env_remove("VERIPORT_ROLE_CALL");
    // 从一次运行里继承来的编号会让这里的事件算到那次运行头上。
    command.env_remove(crate::events::RUN_ENV);
    Ok(command)
}

/// 用户自己的 Claude Code 配置目录。
/// 另起一个进程写进度汇报。它不在这次运行的进程组里，起不来也不影响运行。
fn narrate(veriport: &Path, record: &Path, model: &str) {
    let job = crate::narrate::Job { run: record.to_path_buf(), model: model.to_string(), every_seconds: crate::narrate::EVERY.as_secs() };
    let Ok(job) = serde_json::to_string(&job) else { return };
    let mut command = crate::background_command(veriport);
    command.arg("narrate").env(crate::narrate::JOB_ENV, job).env(crate::lang::ENV, crate::lang::current().code());
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    if let Ok(mut child) = command.spawn() {
        // 界面开着的时候替它收尾，不留下僵尸进程。
        std::thread::spawn(move || child.wait());
    }
}

fn claude_home() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::home_dir().unwrap_or_default().join(".claude"))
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

/// 一条会话对应一个任务。相同标题的独立任务不能合并，无会话的命令行运行各自保留。
pub fn tasks(workdir: &Path) -> Vec<(Run, usize)> {
    let mut indices = BTreeMap::<String, usize>::new();
    let mut tasks: Vec<(Run, usize)> = Vec::new();
    for run in list(workdir) {
        if let Some(conversation) = run.conversation() {
            if let Some(&index) = indices.get(&conversation) {
                tasks[index].1 += 1;
                continue;
            }
            indices.insert(conversation, tasks.len());
        }
        tasks.push((run, 1));
    }
    tasks
}

#[cfg(not(windows))]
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
            #[cfg(windows)]
            None if crate::tty::windows::alive(self.pid, self.created) => State::Running,
            #[cfg(not(windows))]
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
            // 带界面的运行没有逐条写 log，按写下退出码的时间算。
            let last = if self.session.is_some() { &self.exit } else { &self.log };
            let modified = fs::metadata(last).ok()?.modified().ok()?;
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

    /// 进度汇报存在哪里。
    pub fn brief_path(&self) -> PathBuf {
        self.log.with_extension("brief.json")
    }

    /// 到现在为止的进度汇报；还没有写过时为空。
    pub fn brief(&self) -> Option<crate::narrate::Brief> {
        crate::narrate::Brief::read(&self.brief_path())
    }

    /// 监督者和各个角色还没写完的话。只有 pi 的运行有，运行结束就没有了。
    pub fn live(&self) -> Vec<crate::drive::Live> {
        // 被强行停下的运行来不及删掉这个文件，所以只在运行中读它。
        if self.state() != State::Running {
            return Vec::new();
        }
        crate::drive::read_live(&self.log.with_extension("live"))
    }

    /// 这次运行能不能收到研究者写的话：由 `veriport drive` 驱动、还在运行的 pi 才能。
    pub fn listens(&self) -> bool {
        self.log.with_extension("inbox").is_file() && self.state() == State::Running
    }

    /// 对监督者说一句话。它在当前这一步做完后看到；正在等某个角色干活时，要等那个角色交回来。
    pub fn tell(&self, text: &str) -> Result<()> {
        if text.trim().is_empty() {
            bail!("{}", t!("nothing to send", "没有要发送的内容"));
        }
        if !self.listens() {
            bail!("{}", t!("this run no longer takes messages", "这次运行已经不接收消息"));
        }
        crate::drive::post(&self.log.with_extension("inbox"), text)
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
        #[cfg(windows)]
        crate::tty::windows::stop(self.pid, self.created)?;
        #[cfg(not(windows))]
        if !self.exit.exists() {
            // sh 那一层可能来不及写退出码；补上，免得状态一直显示“进程已不在”。
            let _ = fs::write(&self.exit, "143\n");
        }
        Ok(())
    }

    /// pi 给这次运行的会话编的号：逐条记录的第一行。会话开始之前还没有。
    pub fn pi_session(&self) -> Option<String> {
        use std::io::BufRead;
        if self.config.agent != "pi" {
            return None;
        }
        let mut line = String::new();
        std::io::BufReader::new(fs::File::open(&self.log).ok()?.take(4096)).read_line(&mut line).ok()?;
        let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
        let id = value.get("id").filter(|_| value.get("type").and_then(|kind| kind.as_str()) == Some("session"))?.as_str()?;
        // 编号要作为命令行参数交给 pi：只认十六进制数字和连字符。
        (id.len() >= 8 && id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-')).then(|| id.to_string())
    }

    /// 这次运行属于哪一条对话：接着做的几次运行是同一条。
    pub fn conversation(&self) -> Option<String> {
        self.session.as_ref().map(|session| session.id.clone()).or_else(|| self.pi_session())
    }

    /// 停下之后能不能接着原来的对话做。
    pub fn resumable(&self) -> bool {
        self.conversation().is_some()
    }

    /// 这次运行做的项目，见 [`crate::owners`]；刚启动还看不出来时为空。
    /// 要读全部项目的事件日志：一次要问好几个运行时用 [`crate::owners::projects_of_runs`]。
    pub fn project(&self) -> Option<PathBuf> {
        crate::owners::projects_of_runs(&self.workdir).remove(&self.id)
    }

    pub fn progress(&self) -> Progress {
        progress(&self.transcript().unwrap_or_else(|| self.log.clone()), &self.errors)
    }

    /// Claude Code 自己写的会话记录（主会话）。会话开始之前还没有。
    fn session_log(&self) -> Option<PathBuf> {
        let session = self.session.as_ref()?;
        let name = format!("{}.jsonl", session.id);
        fs::read_dir(session.home.join("projects")).ok()?.flatten().map(|entry| entry.path().join(&name)).find(|path| path.is_file())
    }

    /// 逐条记录：无界面运行的是我们自己存的，带界面运行的是 Claude Code 的会话记录。
    pub fn transcript(&self) -> Option<PathBuf> {
        match self.session {
            Some(_) => self.session_log(),
            None => Some(self.log.clone()),
        }
    }

    /// 带界面的运行里出场过的角色，以及它是否还在干活。
    ///
    /// 取自 Claude Code 在会话目录里给每个子 Agent 留的说明；格式不是公开约定，读不懂就当没有。
    pub fn crew(&self) -> BTreeMap<String, bool> {
        let mut crew = BTreeMap::new();
        if self.config.agent == "pi" {
            return self.pi_crew();
        }
        let Some(log) = self.session_log() else { return crew };
        for (role, _, working) in Self::agent_logs(&log) {
            *crew.entry(role.to_string()).or_insert(false) |= working;
        }
        crew
    }

    /// pi 的运行：角色的每一步都转述在逐条记录里，只看最后一段就知道现在是谁在干活。
    fn pi_crew(&self) -> BTreeMap<String, bool> {
        use std::io::{Read, Seek, SeekFrom};
        const TAIL: u64 = 512 * 1024;
        let mut crew = BTreeMap::new();
        let Ok(mut file) = fs::File::open(&self.log) else { return crew };
        let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        let mut bytes = Vec::new();
        if file.seek(SeekFrom::Start(size.saturating_sub(TAIL))).is_err() || file.read_to_end(&mut bytes).is_err() {
            return crew;
        }
        // 几个角色可以同时干活，按每次调用的编号分别记。
        let mut working: BTreeMap<String, String> = BTreeMap::new();
        for line in String::from_utf8_lossy(&bytes).lines() {
            let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let text = |at: &str| value.pointer(at).and_then(|text| text.as_str()).unwrap_or_default();
            let call = text("/toolCallId").to_string();
            match text("/type") {
                "tool_execution_end" if text("/toolName") == "veriport_role" => {
                    let role = [working.remove(&call).unwrap_or_default(), text("/result/details/role").to_string()].into_iter().find(|role| !role.is_empty());
                    if let Some(role) = role {
                        crew.entry(role).or_insert(false);
                    }
                }
                kind @ ("tool_execution_start" | "tool_execution_update") => {
                    let role = if kind == "tool_execution_update" { text("/partialResult/details/role") } else if text("/toolName") == "veriport_role" { text("/args/role") } else { "" };
                    let role = role.trim_start_matches("veriport:");
                    if ROLES.contains(&role) {
                        crew.insert(role.to_string(), false);
                        working.insert(call, role.to_string());
                    }
                }
                _ => {}
            }
        }
        if self.state() == State::Running {
            for role in working.into_values() {
                crew.insert(role, true);
            }
        }
        crew
    }

    /// 每次派工各有一份记录。同一个角色可以同时有多份，不能按角色覆盖。
    pub fn agent_logs(log: &Path) -> Vec<(&'static str, PathBuf, bool)> {
        let mut logs = Vec::new();
        for entry in fs::read_dir(log.with_extension("").join("subagents")).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".meta.json")) else { continue };
            let Some(meta) = fs::read_to_string(entry.path()).ok().and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok()) else { continue };
            let role = meta.get("agentType").and_then(serde_json::Value::as_str).unwrap_or_default();
            let role = role.rsplit(':').next().unwrap_or(role);
            if let Some(role) = ROLES.into_iter().find(|r| *r == role) {
                let working = !meta.get("finished").and_then(serde_json::Value::as_bool).unwrap_or(false);
                logs.push((role, entry.path().with_file_name(format!("{stem}.jsonl")), working));
            }
        }
        logs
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
        // 里程碑的分支和对照副本是项目的一部分，不单独算一个项目：决定记进副本是不算数的。
        let part = entry.path().join(crate::branches::MARK).is_file() || crate::shadow::origin(&entry.path()).is_some_and(|main| main.is_dir());
        if entry.path().is_dir() && !part {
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
    /// 结束时 Agent 给出的汇总（回合数、用时、是否出错）。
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
    let said = |key: &str, parts: Vec<String>| -> Option<(String, String)> {
        let parts: Vec<String> = parts.into_iter().filter(|part| !part.trim().is_empty()).collect();
        let who = crate::events::actor_label(key);
        (!parts.is_empty()).then(|| (key.to_string(), tf!("{who}  {}", "{who}　{}", parts.join(t!("  |  ", "　｜　")))))
    };
    let text = match value.get("type")?.as_str()? {
        // ── pi 的 JSON 输出 ──
        "tool_execution_start" => {
            let name = value.get("toolName")?.as_str()?;
            let args = value.get("args");
            let detail = ["description", "command", "path", "pattern"].iter().find_map(|key| args?.get(key)?.as_str()).unwrap_or_default();
            let call = match (name, args.and_then(|args| args.get("role")).and_then(|role| role.as_str())) {
                ("veriport_role", Some(role)) => tf!("{role}: {}", "{role}：{}", clip(detail, 100)),
                _ => tf!("{name}: {}", "{name}：{}", clip(detail, 100)),
            };
            return said("main", vec![call]);
        }
        // 角色 Agent 的每一步，由 `veriport_role` 工具转述。
        "tool_execution_update" => {
            let details = value.pointer("/partialResult/details")?;
            let role = details.get("role")?.as_str()?;
            // 结果和发言只给“Agent 活动”页看，进度里一步一行。
            if !matches!(details.get("kind").and_then(|kind| kind.as_str()), None | Some("call")) {
                return None;
            }
            return said(role, vec![clip(details.get("call")?.as_str()?, 110)]);
        }
        "tool_execution_end" if value.get("isError").and_then(|flag| flag.as_bool()) == Some(true) => {
            let tool = value.get("toolName").and_then(|name| name.as_str()).unwrap_or(t!("tool", "工具"));
            let message = value.pointer("/result/content/0/text").and_then(|text| text.as_str()).unwrap_or_default();
            // 防护拦下的调用和普通的失败分开说。
            if message.starts_with("veriport") {
                tf!("not permitted  {tool}: {}", "未获许可　{tool}：{}", clip(message, 110))
            } else {
                tf!("failed  {tool}: {}", "失败　{tool}：{}", clip(message, 110))
            }
        }
        "message_end" if value.pointer("/message/role").and_then(|role| role.as_str()) == Some("assistant") => {
            let mut parts = Vec::new();
            for block in value.pointer("/message/content").and_then(|content| content.as_array()).into_iter().flatten() {
                if block.get("type").and_then(|kind| kind.as_str()) == Some("text") {
                    parts.push(clip(block.get("text").and_then(|text| text.as_str()).unwrap_or_default(), 120));
                }
            }
            if let Some(error) = value.pointer("/message/errorMessage").and_then(|text| text.as_str()) {
                parts.push(tf!("model error: {}", "模型出错：{}", clip(error, 110)));
            }
            return said("main", parts);
        }
        "agent_end" => {
            let messages = value.get("messages").and_then(|messages| messages.as_array());
            let replies: Vec<&serde_json::Value> =
                messages.into_iter().flatten().filter(|message| message.get("role").and_then(|role| role.as_str()) == Some("assistant")).collect();
            let last = replies.last();
            let failed = last.is_some_and(|message| matches!(message.get("stopReason").and_then(|reason| reason.as_str()), Some("error" | "aborted")));
            let text = last
                .and_then(|message| message.get("content")?.as_array())
                .into_iter()
                .flatten()
                .filter_map(|block| block.get("text")?.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let error = last.and_then(|message| message.get("errorMessage")?.as_str()).unwrap_or_default();
            tf!(
                "{}, {} turns: {}",
                "{}，{} 个回合：{}",
                if failed { t!("ended with an error", "出错结束") } else { t!("finished", "结束") },
                replies.len(),
                clip(if text.is_empty() { error } else { &text }, 160)
            )
        }
        // ── Claude Code 的 stream-json ──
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
        if line.starts_with("{\"type\":\"result\"") || line.starts_with("{\"type\":\"agent_end\"") {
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
    // 停止时 shell 自己报的一行，以及 Claude Code 对网关模型名的提示，都不是出错。
    let noise = |line: &&str| !line.starts_with("Terminated") && !line.starts_with("[claude-code:unrecognized_model]");
    progress.errors = stderr.lines().filter(noise).rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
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
        // 来源说了的能力要读出来；没说的留空。
        let text = r#"{"data":[{"id":"a","reasoning":true,"reasoning_levels":["low","high"],"context_window":1048576,"max_output_tokens":131072},{"id":"b"}]}"#;
        let models = parse_models(text, &[]).unwrap();
        assert_eq!((models[0].reasoning, models[0].reasoning_levels.len(), models[0].context, models[0].output), (Some(true), 2, 1048576, 131072));
        assert_eq!((models[1].reasoning, models[1].context), (None, 0));
    }

    #[test]
    fn a_blocked_or_missing_model_cannot_be_launched() {
        crate::lang::set_for_thread(crate::lang::Lang::Zh);
        let detection = Detection {
            claude: Tool { path: Some("/bin/sh".into()), version: "1".into() },
            veriport: Tool { path: Some("/bin/sh".into()), version: "1".into() },
            git: Tool { path: Some("/bin/sh".into()), version: "1".into() },
            plugin: Some("/tmp".into()),
            gateway: Gateway { reachable: true, ..Default::default() },
            blocked: vec!["deepseek-v4-pro".to_string()],
            ..Default::default()
        };
        let mut config = Config { agent: "claude".into(), request: "用 Rust 重写 bwa".into(), ..Default::default() };
        assert!(config.problems(&detection).iter().any(|problem| problem.contains("选一个模型")));
        config.model = "deepseek/deepseek-v4-pro".into();
        assert!(config.problems(&detection).iter().any(|problem| problem.contains("已被排除")));
        config.model = "deepseek/deepseek-flash".into();
        assert!(config.problems(&detection).is_empty());
        config.subagent_model = "deepseek/deepseek-v4-pro".into();
        assert!(!config.problems(&detection).is_empty());
        // 用自己的登录时不需要网关，也可以不指定模型。
        let own = Config { agent: "claude".into(), request: "x".into(), gateway: String::new(), ..Default::default() };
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
