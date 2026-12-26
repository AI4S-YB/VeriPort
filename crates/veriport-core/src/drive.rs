//! 驱动一个没有界面的 pi。
//!
//! `pi -p` 做完就退出，中途没法对它说话，逐字输出也只能整条滤掉。这里改用 pi 的 RPC 方式
//! （`pi --mode rpc`）：命令从标准输入送进去，事件从标准输出出来。驱动做三件事：
//!
//! - 把任务交给 pi，在它做完（`agent_settled`）后关掉输入让它退出，退出码照旧；
//! - 把事件写到标准输出（由启动器的脚本接进运行记录），逐字增量不进记录，只更新一个很小的
//!   “正在写”文件，界面读它来显示还没写完的那句话；
//! - 看着“收件箱”文件：研究者在界面里写的话，运行中作为插话（steer）送给监督者，
//!   空闲时作为新的任务（prompt）。

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// 启动器把任务放在这个环境变量里交给 `veriport drive`。
pub const JOB_ENV: &str = "VERIPORT_DRIVE_JOB";
/// “正在写”的文字最多留这么多字符：界面只显示结尾。
const LIVE_CHARS: usize = 4000;
/// “正在写”文件最快这么久写一次。
const LIVE_EVERY: Duration = Duration::from_millis(120);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    /// pi 和它的参数，不含任务文字。
    pub command: Vec<String>,
    /// 交给 pi 的第一句话。
    pub prompt: String,
    /// “正在写”文件。
    pub live: PathBuf,
    /// 收件箱：研究者写给监督者的话，一行一条 JSON。
    pub inbox: PathBuf,
}

/// 某个角色还没写完的话。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Live {
    /// `main` 是监督者，其余是角色名。
    pub who: String,
    pub text: String,
    /// 这段是思考过程，不是发言。
    #[serde(default)]
    pub thinking: bool,
}

/// 读“正在写”文件。文件不在或写了一半都当作没有。
pub fn read_live(path: &Path) -> Vec<Live> {
    fs::read_to_string(path).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
}

/// 往收件箱里放一句话。一次写完一整行，驱动只读完整的行。
pub fn post(inbox: &Path, text: &str) -> Result<()> {
    let line = json!({"at": chrono::Local::now().timestamp_millis(), "text": text.trim()}).to_string() + "\n";
    let mut file = fs::OpenOptions::new().append(true).open(inbox).with_context(|| inbox.display().to_string())?;
    file.write_all(line.as_bytes())?;
    Ok(())
}

struct Shared {
    stdin: Option<ChildStdin>,
    /// pi 正在做事：这时的话作为插话送进去。
    busy: bool,
    /// 已经让 pi 退出，不再转交。
    closed: bool,
    /// 收件箱读到哪里。
    offset: u64,
    inbox: PathBuf,
}

impl Shared {
    fn send(&mut self, record: Value) -> bool {
        let Some(stdin) = self.stdin.as_mut() else { return false };
        stdin.write_all((record.to_string() + "\n").as_bytes()).and_then(|_| stdin.flush()).is_ok()
    }

    /// 把收件箱里新来的话交给 pi。返回交了几条。
    fn deliver(&mut self) -> usize {
        if self.closed {
            return 0;
        }
        let Ok(mut file) = fs::File::open(&self.inbox) else { return 0 };
        let mut text = String::new();
        if file.seek(SeekFrom::Start(self.offset)).is_err() || file.read_to_string(&mut text).is_err() {
            return 0;
        }
        let mut delivered = 0;
        // 只处理写完整的行。
        let complete = text.rfind('\n').map_or(0, |end| end + 1);
        for line in text[..complete].lines() {
            let said = serde_json::from_str::<Value>(line).ok().and_then(|value| value["text"].as_str().map(str::to_string)).unwrap_or_default();
            if said.trim().is_empty() {
                continue;
            }
            let how = if self.busy { "steer" } else { "prompt" };
            if !self.send(json!({"id": "veriport-say", "type": how, "message": said})) {
                break;
            }
            self.busy = true;
            delivered += 1;
            emit(&json!({"type": "veriport_user", "text": said, "at": chrono::Local::now().timestamp_millis(), "how": how}));
        }
        self.offset += complete as u64;
        delivered
    }
}

/// 往运行记录里写一行。
fn emit(record: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{record}");
    let _ = out.flush();
}

/// 记“正在写”的文字，隔一会儿落一次盘。
struct LiveFile {
    path: PathBuf,
    who: BTreeMap<String, Live>,
    written: Instant,
    dirty: bool,
}

impl LiveFile {
    fn set(&mut self, who: &str, text: &str, thinking: bool, append: bool) {
        let entry = self.who.entry(who.to_string()).or_insert_with(|| Live { who: who.to_string(), ..Live::default() });
        if !append || entry.thinking != thinking {
            entry.text.clear();
        }
        entry.thinking = thinking;
        entry.text.push_str(text);
        let extra = entry.text.chars().count().saturating_sub(LIVE_CHARS);
        if extra > 0 {
            entry.text = entry.text.chars().skip(extra).collect();
        }
        self.dirty = true;
        self.flush(false);
    }

    fn clear(&mut self, who: &str) {
        if self.who.remove(who).is_some() {
            self.dirty = true;
            self.flush(true);
        }
    }

    fn flush(&mut self, now: bool) {
        if !self.dirty || (!now && self.written.elapsed() < LIVE_EVERY) {
            return;
        }
        let rows: Vec<&Live> = self.who.values().filter(|live| !live.text.trim().is_empty()).collect();
        // 先写到旁边再改名：界面不会读到写了一半的文件。
        let part = self.path.with_extension("live.part");
        if fs::write(&part, serde_json::to_string(&rows).unwrap_or_default()).is_ok() {
            let _ = fs::rename(&part, &self.path);
        }
        self.written = Instant::now();
        self.dirty = false;
    }
}

/// 一行事件要不要进运行记录。逐字增量和每一轮的起止占原始输出的九成，不进。
fn logged(kind: &str, record: &Value) -> bool {
    match kind {
        "message_update" | "message_start" | "turn_start" | "turn_end" | "response" | "extension_ui_request" | "agent_settled" | "queue_update" => false,
        "tool_execution_update" => {
            let tool = record["toolName"].as_str().unwrap_or_default();
            !matches!(tool, "bash" | "powershell" | "read" | "write" | "edit" | "grep" | "find" | "ls")
        }
        _ => true,
    }
}

/// 驱动一次运行，返回退出码。
pub fn run(job: Job) -> Result<i32> {
    let (program, arguments) = job.command.split_first().context("drive: empty command")?;
    let mut child = Command::new(program)
        .args(arguments)
        .env_remove(JOB_ENV)
        // 让扩展把角色还没写完的话也送过来。
        .env("VERIPORT_PI_STREAM", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("cannot start {program}"))?;
    let stdout = child.stdout.take().context("drive: no stdout")?;
    if !job.inbox.exists() {
        fs::write(&job.inbox, "")?;
    }
    let offset = fs::metadata(&job.inbox).map(|meta| meta.len()).unwrap_or(0);
    let shared = Arc::new(Mutex::new(Shared { stdin: child.stdin.take(), busy: true, closed: false, offset, inbox: job.inbox.clone() }));
    {
        let mut shared = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        // 先问会话编号：运行记录的第一行要有它，“接着做”靠它找到这次会话。
        shared.send(json!({"id": "veriport-state", "type": "get_state"}));
        shared.send(json!({"id": "veriport-prompt", "type": "prompt", "message": job.prompt}));
    }
    let live = Arc::new(Mutex::new(LiveFile { path: job.live.clone(), who: BTreeMap::new(), written: Instant::now(), dirty: false }));
    // 收件箱由另一个线程看着：pi 在等模型时标准输出可能很久没有东西。
    // 它也负责把最后几个字落盘：增量停下来以后不会再有事件来触发写文件。
    let (watcher, pending) = (Arc::clone(&shared), Arc::clone(&live));
    std::thread::spawn(move || {
        for tick in 1u64.. {
            std::thread::sleep(LIVE_EVERY);
            pending.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).flush(false);
            if tick % 3 == 0 {
                let mut shared = watcher.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if shared.closed {
                    break;
                }
                shared.deliver();
            }
        }
    });

    let mut session_seen = false;
    let mut failed = false;
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        // 只按 LF 分行：JSON 字符串里可以有别的 Unicode 换行符。
        if reader.read_until(b'\n', &mut line).unwrap_or(0) == 0 {
            break;
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\n', '\r']);
        if text.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        let kind = record["type"].as_str().unwrap_or_default();
        let mut live = live.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        match kind {
            "session" => session_seen = true,
            "response" => {
                let (id, ok) = (record["id"].as_str().unwrap_or_default(), record["success"].as_bool().unwrap_or(false));
                if id == "veriport-state" && ok && !session_seen {
                    if let Some(session) = record["data"]["sessionId"].as_str() {
                        session_seen = true;
                        emit(&json!({"type": "session", "id": session, "timestamp": chrono::Utc::now().to_rfc3339()}));
                    }
                }
                if id == "veriport-prompt" && !ok {
                    // pi 没有接受任务：照 pi 自己报错的样子记一条，然后结束。
                    let error = record["error"].as_str().unwrap_or("pi rejected the prompt");
                    emit(&json!({"type": "agent_end", "messages": [{"role": "assistant", "content": [], "stopReason": "error", "errorMessage": error}]}));
                    failed = true;
                    let mut shared = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    shared.closed = true;
                    shared.stdin = None;
                }
                if id == "veriport-say" && !ok {
                    emit(&json!({"type": "veriport_user", "text": record["error"].as_str().unwrap_or("not delivered"), "at": chrono::Local::now().timestamp_millis(), "how": "failed"}));
                }
            }
            "extension_ui_request" => {
                // 这里没有人能回答对话框：一律取消，免得 pi 一直等。
                if matches!(record["method"].as_str(), Some("select" | "confirm" | "input" | "editor")) {
                    let mut shared = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                    shared.send(json!({"type": "extension_ui_response", "id": record["id"], "cancelled": true}));
                }
            }
            "agent_start" => shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).busy = true,
            "message_start" => live.clear("main"),
            "message_update" => {
                let update = &record["assistantMessageEvent"];
                match update["type"].as_str().unwrap_or_default() {
                    "text_delta" => live.set("main", update["delta"].as_str().unwrap_or_default(), false, true),
                    "thinking_delta" => live.set("main", update["delta"].as_str().unwrap_or_default(), true, true),
                    _ => {}
                }
            }
            "message_end" => {
                live.clear("main");
                let message = &record["message"];
                if message["role"] == "assistant" {
                    failed = matches!(message["stopReason"].as_str(), Some("error" | "aborted"));
                }
            }
            "tool_execution_update" => {
                let details = &record["partialResult"]["details"];
                if let Some(role) = details["role"].as_str() {
                    match details["kind"].as_str().unwrap_or_default() {
                        // 角色还没写完的话，由扩展隔一会儿送来一次全文的结尾。
                        "stream" => {
                            live.set(role, details["text"].as_str().unwrap_or_default(), details["thinking"].as_bool().unwrap_or(false), false);
                            continue;
                        }
                        _ => live.clear(role),
                    }
                }
            }
            "tool_execution_end" => {
                if record["toolName"] == "veriport_role" {
                    let roles: Vec<String> = live.who.keys().filter(|who| *who != "main").cloned().collect();
                    for role in roles {
                        live.clear(&role);
                    }
                }
            }
            "agent_settled" => {
                // pi 不会再自己往下做了。收件箱里还有话就接着做，没有就让它退出。
                let mut shared = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                shared.busy = false;
                if shared.deliver() == 0 {
                    shared.closed = true;
                    shared.stdin = None;
                }
            }
            _ => {}
        }
        drop(live);
        if logged(kind, &record) {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{text}");
            let _ = out.flush();
        }
    }
    {
        let mut shared = shared.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        shared.closed = true;
        shared.stdin = None;
    }
    let _ = fs::remove_file(&job.live);
    let status = child.wait()?;
    #[cfg(unix)]
    let code = {
        use std::os::unix::process::ExitStatusExt;
        status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(15))
    };
    #[cfg(not(unix))]
    let code = status.code().unwrap_or(1);
    Ok(if code == 0 && failed { 1 } else { code })
}
