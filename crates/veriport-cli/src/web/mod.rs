//! `veriport web`：在浏览器里用 VeriPort。给没有桌面应用的 Linux 和 Windows 的 WSL 用，macOS 上也能用。
//!
//! 能打开这个网页的人就能启动运行、替研究者记录决定，所以：
//!
//! - 只监听本机（127.0.0.1），并核对 `Host`，别的网站借域名指过来也没用；
//! - 每个请求都要带一把只在内存里的钥匙。链接里的不是钥匙，而是一次性的码：
//!   浏览器打开时换成钥匙，码随即作废。之后在进程列表或终端记录里看到链接的程序（包括正在移植的 Agent）用不了它；
//! - 钥匙放在请求头里，不用 cookie：cookie 会发给本机其他端口上的服务，也会被别的网站借用。

mod app;
mod history;
mod http;
mod view;

use std::io::{IsTerminal, Read, Seek, SeekFrom};
use std::net::TcpListener;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use veriport_core::lang::{self, Lang};
use veriport_core::transcript::Kind;
use veriport_core::tty::Message;
use veriport_core::documents::Saved;
use veriport_core::{branches, documents, hosted, launch, panel, prefs, t, tf};

use app::Shared;
use http::{Request, Response};

pub const DEFAULT_PORT: u16 = 3426;
/// 一次最多给多少字节的画面。
const SCREEN_CHUNK: u64 = 2 * 1024 * 1024;
/// 没有新画面时最多等这么久再回答。
const SCREEN_WAIT: Duration = Duration::from_secs(10);

/// 编进程序里的网页文件：路径、类型、内容。它们不含任何秘密，不用钥匙就能取。
const FILES: [(&str, &str, &str); 8] = [
    ("/", "text/html; charset=utf-8", include_str!("../../web/index.html")),
    ("/app.css", "text/css; charset=utf-8", include_str!("../../web/app.css")),
    ("/environment.js", "text/javascript; charset=utf-8", include_str!("../../web/environment.js")),
    ("/app.js", "text/javascript; charset=utf-8", include_str!("../../web/app.js")),
    ("/xterm.css", "text/css; charset=utf-8", include_str!("../../web/xterm/xterm.css")),
    ("/xterm.js", "text/javascript; charset=utf-8", include_str!("../../web/xterm/xterm.js")),
    ("/addon-fit.js", "text/javascript; charset=utf-8", include_str!("../../web/xterm/addon-fit.js")),
    ("/addon-unicode11.js", "text/javascript; charset=utf-8", include_str!("../../web/xterm/addon-unicode11.js")),
];

struct Site {
    shared: Arc<Shared>,
    /// 这次启动的钥匙。
    token: String,
    /// 还没有用过的一次性码。
    codes: Mutex<Vec<(String, Instant)>>,
    port: u16,
}

fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// 比较用的时间不透露有多少个字符对上了。
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |diff, (a, b)| diff | (a ^ b)) == 0
}

/// A new SSH session can request a fresh one-use URL over a mode-0600
/// control socket. Neither the bearer token nor a link is written to disk.
pub fn scheduler()->Result<()>{
    let root=hosted::service_root()?;
    let workdir=hosted::workspace()?;
    let configured = std::env::var("VERIPORT_SCHEDULER_PORT").ok().map(|value|value.parse::<u16>()).transpose()?;
    let listener=listen(Some(configured.unwrap_or(0)))?;
    let port=listener.local_addr()?.port();
    let site=Arc::new(Site{shared:Shared::new(workdir),token:random()?,codes:Default::default(),port});
    let page=site.clone();
    std::thread::spawn(move||http::serve(listener,move|req|page.answer(&req)));
    hosted::serve(&root,move||site.link())
}

/// 打开网页，直到用户按 Ctrl+C。`dir` 是命令行给的工作目录，空表示没有给。
pub fn run(dir: Option<&Path>, port: Option<u16>, open: bool) -> Result<()> {
    let workdir = match dir {
        Some(dir) => dir.canonicalize().with_context(|| dir.display().to_string())?,
        None => match std::env::current_dir() {
            // 在某个移植的目录里启动，就看那一个；否则用上次的。
            Ok(dir) if dir.join(launch::RUNS_DIR).is_dir() || !launch::projects(&dir).is_empty() => dir,
            _ => prefs::last_workdir(),
        },
    };
    let listener = listen(port)?;
    let port = listener.local_addr()?.port();
    let site = Arc::new(Site { shared: Shared::new(workdir), token: random()?, codes: Default::default(), port });
    let link = site.link()?;
    println!("{}", tf!("VeriPort is running. Open this link in your browser (it works once):\n\n  {link}\n", "VeriPort 已启动。在浏览器里打开这个链接（只能用一次）：\n\n  {link}\n"));
    if std::env::var_os("SSH_CONNECTION").is_some() {
        println!(
            "{}",
            tf!(
                "This is a remote machine. On your own computer, first run:\n\n  ssh -N -L {port}:127.0.0.1:{port} <this machine>\n",
                "这是一台远程机器。先在你自己的电脑上运行：\n\n  ssh -N -L {port}:127.0.0.1:{port} <这台机器>\n"
            )
        );
    } else if open && !open_browser(&link) {
        println!("{}", t!("The browser could not be opened from here; copy the link into it.", "没能自动打开浏览器，请把链接复制过去。"));
    }
    println!("{}", t!("Keep this window open while you use the page. Press Ctrl+C to stop it.", "使用网页时不要关闭这个窗口。按 Ctrl+C 停止。"));
    if std::io::stdin().is_terminal() {
        println!("{}", t!("Press Enter for a new link.", "按回车得到一个新链接。"));
        let site = site.clone();
        std::thread::spawn(move || {
            for _ in std::io::stdin().lines().map_while(Result::ok) {
                let Ok(link) = site.link() else { return };
                println!("  {link}");
                if open && std::env::var_os("SSH_CONNECTION").is_none() {
                    open_browser(&link);
                }
            }
        });
    }
    http::serve(listener, move |request| site.answer(&request));
    Ok(())
}

/// 指定了端口就只用它；否则从默认的开始找一个空着的。
fn listen(port: Option<u16>) -> Result<TcpListener> {
    if let Some(port) = port {
        return TcpListener::bind(("127.0.0.1", port)).with_context(|| tf!("cannot listen on port {port}", "无法使用端口 {port}"));
    }
    (DEFAULT_PORT..DEFAULT_PORT + 20)
        .chain([0])
        .find_map(|port| TcpListener::bind(("127.0.0.1", port)).ok())
        .context(t!("no free port", "没有空闲的端口"))
}

/// 用系统的浏览器打开链接。链接只由本机地址和十六进制数字组成，交给哪个程序都不用转义。
fn open_browser(link: &str) -> bool {
    let run = |program: PathBuf, arguments: &[&str], dir: Option<&str>| {
        let mut command = Command::new(program);
        command.args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(dir) = dir.filter(|dir| Path::new(dir).is_dir()) {
            command.current_dir(dir);
        }
        command.status().is_ok_and(|status| status.success())
    };
    if cfg!(target_os = "macos") {
        return run(PathBuf::from("/usr/bin/open"), &[link], None);
    }
    if app::wsl() {
        // 用 Windows 的浏览器。先试 wslu 的 wslview，再直接调用 Windows 自己的程序。
        if let Some(wslview) = launch::which("wslview") {
            if run(wslview, &[link], None) {
                return true;
            }
        }
        const WINDOWS: &str = "/mnt/c/Windows/System32";
        let windows = |name: &str, place: &str| launch::which(name).unwrap_or_else(|| Path::new(WINDOWS).join(place));
        // 从 Windows 的目录里启动：cmd.exe 不认 Linux 的当前目录。
        return run(windows("powershell.exe", "WindowsPowerShell/v1.0/powershell.exe"), &["-NoProfile", "-NonInteractive", "-Command", &format!("Start-Process '{link}'")], Some(WINDOWS))
            || run(windows("cmd.exe", "cmd.exe"), &["/c", "start", "", link], Some(WINDOWS));
    }
    // 没有图形界面时不试：xdg-open 会在终端里打开文字浏览器。
    let graphical = ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    graphical && launch::which("xdg-open").is_some_and(|program| run(program, &[link], None))
}

impl Site {
    /// 一个新的、只能用一次的链接。码放在 # 后面，浏览器不会把它写进请求。
    fn link(&self) -> Result<String> {
        let code = random()?[..32].to_string();
        let mut codes = self.codes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if codes.len()>=16 {codes.remove(0);}
        codes.push((code.clone(), Instant::now()));
        // Windows 只保证把 localhost 转给 WSL。
        let host = if app::wsl() { "localhost" } else { "127.0.0.1" };
        Ok(format!("http://{host}:{}/#{code}", self.port))
    }

    fn redeem(&self, code: &str) -> Option<&str> {
        let mut codes = self.codes.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        codes.retain(|(_, created)| created.elapsed() < Duration::from_secs(300));
        let at = codes.iter().position(|(known, _)| same(known, code))?;
        codes.remove(at);
        Some(&self.token)
    }

    fn answer(&self, request: &Request) -> Response {
        // 经 ssh 转发时用户那头的端口可能不同，所以只看主机名。
        let host = request.header("host");
        let name = host.rsplit_once(':').filter(|(_, port)| port.bytes().all(|byte| byte.is_ascii_digit())).map_or(host, |(name, _)| name);
        if !matches!(name, "127.0.0.1" | "localhost" | "[::1]") {
            return Response::error(403, "this page is only served to this computer");
        }
        if request.method == "GET" {
            if let Some((_, kind, text)) = FILES.iter().find(|(path, ..)| *path == request.path) {
                return Response::new(200, kind, text.as_bytes());
            }
        }
        if request.method == "POST" && request.path == "/api/enter" {
            let code = serde_json::from_slice::<Value>(&request.body).ok().and_then(|body| Some(body.get("code")?.as_str()?.to_string())).unwrap_or_default();
            return match self.redeem(&code) {
                Some(token) => Response::json(200, &json!({"token": token})),
                None => Response::error(403, "this link was already used"),
            };
        }
        if !same(request.header("x-veriport-token"), &self.token) {
            return Response::error(403, "no access");
        }
        let result = match request.method.as_str() {
            "GET" => self.get(request),
            _ => self.post(request),
        };
        result.unwrap_or_else(|error| Response::error(400, format!("{error:#}")))
    }

    fn get(&self, request: &Request) -> Result<Response> {
        let shared = &self.shared;
        Ok(match request.path.as_str() {
            "/api/state" => {
                let mut app = shared.refreshed(false);
                // 正在做决定或看历史的网页带着 hold：不在使用者手底下换项目。
                if request.query("hold").is_empty() && !app::server() {
                    app.follow();
                }
                Response::json(200, &view::state(&app))
            }
            "/api/personas" => Response::json(200, &view::personas()),
            "/api/events" => Response::json(200, &view::events(&shared.refreshed(false))),
            "/api/history" => Response::json(200, &history::list(&shared.history_project(None)?)),
            "/api/rollback" => Response::json(200, &history::preview(&shared.history_project(Some(request.query("dir")))?, request.query("id"))?),
            "/api/leftovers" => Response::json(200, &view::leftovers(&shared.leftovers(request.query("run"))?)),
            "/api/decision-review" => Response::json(200, &json!(shared.decision_review(request.query("dir"), request.query("id"), request.query("revision"))?)),
            "/api/document" => Response::json(200, &view::document(&shared.document(request.query("dir"), request.query("rel"))?)),
            "/api/dirs" if !app::server() => Response::json(200, &directories(request.query("path"))?),
            "/api/log" => {
                let (start, lines, more) = shared.log(request.query("target"), request.query("from").parse().unwrap_or(0));
                let lines: Vec<Value> = lines
                    .iter()
                    .map(|line| {
                        let kind = match line.kind {
                            Kind::Say => "say",
                            Kind::Call => "call",
                            Kind::Output => "output",
                            Kind::Failure => "failure",
                            Kind::Denied => "denied",
                            Kind::Note => "note",
                        };
                        json!([kind, line.who, line.at, line.text])
                    })
                    .collect();
                let live: Vec<Value> = shared.live(request.query("target")).iter().map(|live| json!([live.who, live.text, live.thinking])).collect();
                Response::json(200, &json!({"start": start, "lines": lines, "more": more, "live": live}))
            }
            "/api/screen" => self.screen(request)?,
            _ => Response::error(404, "not found"),
        })
    }

    /// 一次运行的画面：从 `from` 起的新内容；没有就等一会儿。
    ///
    /// 托管进程会换新文件（见 veriport_core::tty），`file` 是网页正在读的那个的编号；对不上就从头给。
    /// `X-End` 是当时的文件长度：第一次读到那里之前都是旧内容，里面的查询不能再答一遍。
    fn screen(&self, request: &Request) -> Result<Response> {
        let run = self.shared.run(request.query("run"))?;
        let session = run.session.as_ref().context("this run has no screen")?;
        let known: u64 = request.query("file").parse().unwrap_or(0);
        let from: u64 = request.query("from").parse().unwrap_or(0);
        let started = Instant::now();
        loop {
            // 先看结束没有再读：结束之前写出的内容，这一次一定读得到。
            let ended = run.exit.exists();
            if let Ok(mut file) = std::fs::File::open(&session.screen) {
                let meta = file.metadata()?;
                let from = if meta.ino() == known && from <= meta.len() { from } else { 0 };
                if meta.len() > from || meta.ino() != known {
                    file.seek(SeekFrom::Start(from))?;
                    let mut bytes = Vec::new();
                    file.take(SCREEN_CHUNK).read_to_end(&mut bytes)?;
                    let next = from + bytes.len() as u64;
                    let mut response = Response::new(200, "application/octet-stream", bytes);
                    response.headers = vec![("X-File", meta.ino().to_string()), ("X-Next", next.to_string()), ("X-End", meta.len().to_string())];
                    return Ok(response);
                }
            }
            if ended || started.elapsed() > SCREEN_WAIT {
                let mut response = Response::new(200, "application/octet-stream", Vec::new());
                response.headers = vec![("X-File", known.to_string()), ("X-Next", from.to_string()), ("X-End", from.to_string())];
                if ended {
                    response.headers.push(("X-Ended", "1".to_string()));
                }
                return Ok(response);
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    fn post(&self, request: &Request) -> Result<Response> {
        let body: Value = serde_json::from_slice(&request.body).context("bad request")?;
        let text = |name: &str| body.get(name).and_then(Value::as_str).unwrap_or_default();
        let shared = &self.shared;
        let mut said = Value::Null;
        if app::server() && matches!(request.path.as_str(),"/api/workdir"|"/api/project"|"/api/delete") {
            bail!("{}",t!("This service manages one fixed project.","此托管服务只管理指定项目"))
        }
        let _lease = if matches!(request.path.as_str(),"/api/document"|"/api/approve"|"/api/rollback"|"/api/clean") {
            hosted::server_lease()?
        } else { None };
        match request.path.as_str() {
            "/api/environment" => {
                let dir=shared.app().dir.clone();
                anyhow::ensure!(dir==Path::new(text("dir")), "the selected project changed");
                let command:panel::Action=serde_json::from_value(body.get("action").context("missing environment action")?.clone())?;
                said=serde_json::to_value(panel::execute(&dir,text("revision"),command)?)?;
            }
            "/api/keys" => {
                if let (Some(cols), Some(rows)) = (body.get("cols").and_then(Value::as_u64), body.get("rows").and_then(Value::as_u64)) {
                    shared.send(text("run"), Message::Size { cols: u16::try_from(cols)?, rows: u16::try_from(rows)? })?;
                }
                if !text("keys").is_empty() {
                    shared.send(text("run"), Message::Keys(text("keys").to_string()))?;
                }
                return Ok(Response::json(200, &json!({})));
            }
            "/api/lang" => {
                let to = Lang::parse(text("lang")).context("en or zh")?;
                prefs::remember_lang(to);
                lang::set_default(to);
                shared.app().tested = None;
                // 检测结果里的说明是按旧语言写的。
                shared.detect();
                drop(shared.refreshed(true));
            }
            "/api/detect" => shared.detect(),
            "/api/install" => shared.install(text("source"))?,
            "/api/cancel" => {
                if let Some(job) = &shared.app().job {
                    job.cancel();
                }
            }
            "/api/login" => shared.login()?,
            "/api/connect" => shared.connect(text("url"), body.get("key").and_then(Value::as_str))?,
            "/api/own-login" => shared.use_own_login()?,
            "/api/agent" => shared.set_agent(text("agent"))?,
            "/api/model" => shared.pick_model(body.get("role").and_then(Value::as_str), text("model"))?,
            "/api/model-all" => shared.pick_for_all(text("model"))?,
            "/api/tune" => shared.tune(text("model"), text("key"), text("value"))?,
            "/api/test" => shared.test_model(text("model")),
            "/api/workdir" => shared.set_workdir(text("path"))?,
            "/api/project" if !text("dir").is_empty() => shared.switch_project(text("dir"))?,
            "/api/project" => shared.show_project(text("run"))?,
            "/api/recheck" => shared.recheck(),
            "/api/start" => {
                let hours = body.get("maxHours").and_then(Value::as_f64).filter(|hours| (0.0..=1000.0).contains(hours)).context("maxHours")?;
                let parallel = match body.get("parallel") {
                    None | Some(Value::Null) => branches::DEFAULT_PARALLEL,
                    Some(count) => count.as_u64().filter(|count| (1..=9999).contains(count)).context("parallel")? as usize,
                };
                said = json!(shared.start(text("request"), text("permissionMode"), hours, body.get("confirmContract").and_then(Value::as_bool).unwrap_or(false), parallel, text("after"))?);
            }
            "/api/stop" => shared.stop(text("run"))?,
            "/api/review" => shared.review(text("run"))?,
            "/api/delete" => {
                let projects = body.get("projects").and_then(Value::as_array).into_iter().flatten().map(|path| path.as_str().map(PathBuf::from).context("projects")).collect::<Result<Vec<_>>>()?;
                said = json!(shared.delete(text("dir"), text("run"), &projects)?);
            }
            "/api/clean" => said = json!(shared.clean(text("dir"), text("run"))?),
            "/api/say" => shared.say(text("run"), text("text"))?,
            "/api/decide" => said = json!(shared.record(text("dir"), text("id"), text("decision"), text("by"), text("note"), text("revision"))?),
            "/api/ask" => shared.ask(text("dir"), text("id"), text("question"))?,
            "/api/document" => {
                let saved = match shared.save_document(text("dir"), text("rel"), text("version"), text("text"))? {
                    Saved::Done => "done",
                    Saved::Same => "same",
                    Saved::Conflict => "conflict",
                };
                // 还没告诉监督者的都写进同一句话。
                let changed: Vec<String> = body.get("changed").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
                said = json!({"saved": saved, "tell": documents::tell(&changed)});
            }
            "/api/approve" => said = json!(shared.approve(text("dir"), text("by"))?),
            "/api/rollback" => said = json!(shared.rollback(text("dir"), text("id"))?),
            _ => return Ok(Response::error(404, "not found")),
        }
        Ok(Response::json(200, &json!({"said": said, "state": view::state(&shared.refreshed(false))})))
    }
}

/// 选目录用：一个目录下面有哪些子目录。隐藏的不列。
fn directories(text: &str) -> Result<Value> {
    let mut path = if text.is_empty() { prefs::home() } else { app::given_path(text, app::wsl())? };
    // 填的目录还不存在：从最近的上一级开始选。
    while !path.is_dir() {
        if !path.pop() {
            bail!("{}", t!("no such directory", "没有这个目录"));
        }
    }
    let mut names: Vec<String> = std::fs::read_dir(&path)
        .with_context(|| path.display().to_string())?
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| !name.starts_with('.'))
        .collect();
    names.sort_by_key(|name| name.to_lowercase());
    Ok(json!({"path": path, "parent": path.parent(), "names": names, "home": prefs::home()}))
}
