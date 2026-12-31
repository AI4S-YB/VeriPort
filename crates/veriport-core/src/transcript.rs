//! 一次运行的完整记录，按终端的样子逐行给出：模型说的话、运行的命令、命令的输出、被拦下的操作。
//!
//! 运行记录可能有几十 MB，所以只读新增的部分：[`Follower`] 记住读到哪里，
//! 每次 [`Follower::poll`] 返回上次之后多出来的行。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::setup::strip_ansi;

/// 一条命令的输出最多显示多少行，其余的只说还有多少行。
const OUTPUT_LINES: usize = 14;
/// 模型的一段话最多显示多少行。
const SAY_LINES: usize = 60;
/// 一行最多多少个字符：压缩过的 JSON 之类会有几万字符的单行。
const LINE_CHARS: usize = 400;
/// 一次最多读这么多字节，打开很大的旧记录时界面不会停住；剩下的下一次接着读。
const CHUNK: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// 模型说的话。
    Say,
    /// 模型运行的命令或调用的工具。
    Call,
    /// 工具返回的内容。
    Output,
    /// 工具返回了错误。
    Failure,
    /// 没有得到许可，或被 hook 拦下。
    Denied,
    /// 开始、结束等说明。
    Note,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub kind: Kind,
    /// 谁：`main`、角色名（`profiler` 等）、分不清时是 `agent`；说明行为空。
    pub who: String,
    /// 本地时间 `HH:MM:SS`；只有每条消息的第一行有。
    pub at: String,
    pub text: String,
}

/// Claude Code 的一个消息块。角色活动按文件和工具调用编号配对，保留并发操作的真实归属。
#[derive(Debug, Clone)]
pub struct Entry {
    pub kind: Kind,
    pub who: String,
    pub at: String,
    pub timestamp: i64,
    pub text: String,
    pub tool: String,
    pub summary: String,
    pub key: Option<(String, String)>,
    /// 同一份日志中可能有多个同名角色并发工作。
    pub delegation: String,
    /// 做第二个实现的那个 Agent 留下的。两个实现 Agent 的角色名一样，只能这样分开。
    pub second: bool,
    limit: usize,
}

impl Entry {
    pub fn note(kind: Kind, text: String) -> Self {
        Self { kind, text, who: String::new(), at: String::new(), timestamp: 0, tool: String::new(), summary: String::new(), key: None, delegation: String::new(), second: false, limit: 1 }
    }

    /// 网页的逐行记录继续使用原有的显示上限。
    fn lines(self) -> Vec<Line> {
        let mut out = Vec::new();
        let mut lines = self.text.lines();
        for (index, text) in lines.by_ref().take(self.limit).enumerate() {
            let mut line = text.trim_end().to_string();
            if line.chars().count() > LINE_CHARS {
                line = line.chars().take(LINE_CHARS).collect::<String>() + "…";
            }
            out.push(Line { kind: self.kind, who: self.who.clone(), at: if index == 0 { self.at.clone() } else { String::new() }, text: line });
        }
        let remaining = lines.count();
        if remaining > 0 {
            out.push(Line { kind: self.kind, who: self.who, at: String::new(), text: tf!("… {remaining} more lines", "… 还有 {remaining} 行") });
        }
        out
    }
}

/// 跟着一份运行记录往下读。
#[derive(Debug, Default)]
pub struct Follower {
    log: PathBuf,
    offset: u64,
    role: Option<&'static str>,
    /// 这份子会话是第二个实现的。
    second: bool,
    timestamp: i64,
    /// 还没有写完的最后半行。
    partial: Vec<u8>,
    /// Agent 工具调用的编号 → 角色名。
    roles: BTreeMap<String, String>,
    /// 交给第二个实现的 Agent 的那些调用。
    seconds: BTreeSet<String>,
    /// 角色做事的目录 → 那里做的是不是第二个实现。
    places: BTreeMap<String, bool>,
    /// 角色名 → 它的消息来自哪个模型。
    models: BTreeMap<String, String>,
}

impl Follower {
    pub fn new(log: &Path) -> Self {
        Self { log: log.to_path_buf(), ..Default::default() }
    }

    /// 单独的子会话没有主会话里的 parent_tool_use_id，身份以同名元数据为准。
    pub fn agent(log: &Path, role: &'static str) -> Self {
        let meta = fs::read_to_string(log.with_extension("meta.json")).ok().and_then(|text| serde_json::from_str::<Value>(&text).ok()).unwrap_or_default();
        Self { role: Some(role), second: for_second(role, &meta["description"]), ..Self::new(log) }
    }

    /// 上次之后多出来的行。第二项为真表示还有没读完的，应当马上再调用一次。
    pub fn poll(&mut self) -> (Vec<Line>, bool) {
        let (entries, more) = self.poll_entries();
        (entries.into_iter().flat_map(Entry::lines).collect(), more)
    }

    pub fn poll_entries(&mut self) -> (Vec<Entry>, bool) {
        let Ok(mut file) = fs::File::open(&self.log) else { return (Vec::new(), false) };
        let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        if size <= self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            return (Vec::new(), false);
        }
        let mut bytes = std::mem::take(&mut self.partial);
        let before = bytes.len();
        if file.take(CHUNK).read_to_end(&mut bytes).is_err() {
            bytes.truncate(before);
            self.partial = bytes;
            return (Vec::new(), false);
        }
        self.offset += (bytes.len() - before) as u64;
        let complete = bytes.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
        self.partial = bytes.split_off(complete);
        let mut lines = Vec::new();
        for line in String::from_utf8_lossy(&bytes).lines() {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                self.read_entries(&value, &mut lines);
            }
        }
        (lines, self.offset < size)
    }

    #[cfg(test)]
    fn read(&mut self, value: &Value, out: &mut Vec<Line>) {
        let mut entries = Vec::new();
        self.read_entries(value, &mut entries);
        out.extend(entries.into_iter().flat_map(Entry::lines));
    }

    fn read_entries(&mut self, value: &Value, out: &mut Vec<Entry>) {
        if self.read_pi(value, out) {
            return;
        }
        let who = match (self.role, value.get("parent_tool_use_id").and_then(Value::as_str)) {
            (Some(role), _) => role.to_string(),
            (None, None) => "main".to_string(),
            (None, Some(parent)) => self.roles.get(parent).cloned().unwrap_or_else(|| "agent".to_string()),
        };
        let at = clock(value).map(|time| {
            self.timestamp = time.timestamp_micros();
            time.with_timezone(&chrono::Local).format("%H:%M:%S").to_string()
        }).unwrap_or_default();
        let timestamp = self.timestamp;
        let second = value.get("parent_tool_use_id").and_then(Value::as_str).is_some_and(|parent| self.seconds.contains(parent)) || self.second;
        let mut push = |kind: Kind, who: &str, text: &str, limit: usize, block: Option<&Value>| {
            let text = strip_ansi(text);
            let mut entry = Entry::note(kind, text.trim_matches('\n').to_string());
            entry.who = who.to_string();
            entry.at = at.clone();
            entry.timestamp = timestamp;
            entry.second = second;
            entry.delegation = value["parent_tool_use_id"].as_str().unwrap_or_default().to_string();
            entry.limit = limit;
            if let Some(block) = block {
                let key = if kind == Kind::Call { "id" } else { "tool_use_id" };
                entry.key = block.get(key).and_then(Value::as_str).filter(|id| !id.is_empty())
                    .map(|id| (self.log.file_name().unwrap_or_default().to_string_lossy().into_owned(), id.to_string()));
                entry.tool = block.get("name").and_then(Value::as_str).unwrap_or_default().to_string();
                entry.summary = match kind {
                    Kind::Call => {
                        let input = &block["input"];
                        let field = |key: &str| input.get(key).and_then(Value::as_str);
                        match entry.tool.as_str() {
                            "Bash" | "PowerShell" => field("description").or_else(|| field("command")),
                            "Read" | "Write" | "Edit" | "MultiEdit" => field("file_path"),
                            "Glob" | "Grep" => field("pattern"),
                            "SendMessage" => field("summary").or_else(|| field("message")),
                            "SubagentHandback" => field("message"),
                            _ => field("query").or_else(|| field("url")),
                        }.unwrap_or(&entry.text).to_string()
                    }
                    _ => result_summary(value, &entry.text),
                };
            }
            out.push(entry);
        };
        match value.get("type").and_then(Value::as_str).unwrap_or_default() {
            "system" => match value.get("subtype").and_then(Value::as_str).unwrap_or_default() {
                "init" => {
                    let model = value.get("model").and_then(Value::as_str).unwrap_or_default();
                    let version = value.get("claude_code_version").and_then(Value::as_str).unwrap_or_default();
                    push(Kind::Note, "", &tf!("Session started: Claude Code {version}, model {model}", "会话开始：Claude Code {version}，模型 {model}"), 1, None);
                }
                "permission_denied" => {
                    let tool = value.get("tool_name").and_then(Value::as_str).unwrap_or_default();
                    let message = value.get("message").and_then(Value::as_str).unwrap_or_default();
                    push(Kind::Denied, &who, &tf!("not permitted  {tool}: {message}", "未获许可　{tool}：{message}"), 3, None);
                }
                _ => {}
            },
            "assistant" => {
                // 各角色可以用不同的模型：第一次出现时说明，取自服务方返回的消息，不是配置。
                let model = value.pointer("/message/model").and_then(Value::as_str).unwrap_or_default();
                let known = self.models.get(&who).map(String::as_str);
                if !model.is_empty() && !model.starts_with('<') && known != Some(model) {
                    if known.is_some() || who != "main" {
                        push(Kind::Note, &who, &tf!("model {model}", "模型 {model}"), 1, None);
                    }
                    self.models.insert(who.clone(), model.to_string());
                }
                for block in blocks(value) {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => push(Kind::Say, &who, block.get("text").and_then(Value::as_str).unwrap_or_default(), SAY_LINES, None),
                        Some("tool_use") => {
                            let role = block.pointer("/input/subagent_type").and_then(Value::as_str);
                            if let (Some(id), Some(role)) = (block.get("id").and_then(Value::as_str), role) {
                                self.roles.insert(id.to_string(), role.rsplit(':').next().unwrap_or(role).to_string());
                                if for_second(role, &block["input"]["description"]) {
                                    self.seconds.insert(id.to_string());
                                }
                            }
                            let message = matches!(block.get("name").and_then(Value::as_str), Some("SubagentHandback" | "SendMessage"));
                            push(Kind::Call, &who, &call_text(block), if message { SAY_LINES } else { OUTPUT_LINES }, Some(block));
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                for block in blocks(value).filter(|block| block.get("type").and_then(Value::as_str) == Some("tool_result")) {
                    let failed = block.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                    let mut text = result_text(block);
                    if block.get("tool_use_id").and_then(Value::as_str).is_some_and(|id| self.roles.contains_key(id)) {
                        text = report_only(&text);
                    }
                    push(if failed { Kind::Failure } else { Kind::Output }, &who, &text, OUTPUT_LINES, Some(block));
                }
            }
            "result" => {
                let failed = value.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                let turns = value.get("num_turns").and_then(Value::as_u64).unwrap_or(0);
                let minutes = value.get("duration_ms").and_then(Value::as_f64).unwrap_or(0.0) / 60000.0;
                let what = if failed { t!("Ended with an error", "出错结束") } else { t!("Finished", "结束") };
                push(if failed { Kind::Failure } else { Kind::Note }, "", &tf!("{what}: {turns} turns, {minutes:.1} min", "{what}：{turns} 个回合，{minutes:.1} 分钟"), 1, None);
                if failed {
                    push(Kind::Failure, "", value.get("result").and_then(Value::as_str).unwrap_or_default(), OUTPUT_LINES, None);
                }
            }
            _ => {}
        }
    }
}

/// pi 的 JSON 输出（`pi --mode json`）。角色 Agent 的每一步由 `veriport_role` 工具转述，
/// 写在 `tool_execution_update` 的 `partialResult.details` 里，所以一份记录就有全部角色的活动。
impl Follower {
    /// 是 pi 的事件就处理并返回真。
    fn read_pi(&mut self, value: &Value, out: &mut Vec<Entry>) -> bool {
        let kind = value.get("type").and_then(Value::as_str).unwrap_or_default();
        if !matches!(kind, "session" | "message_end" | "tool_execution_start" | "tool_execution_update" | "tool_execution_end" | "agent_end" | "veriport_user") {
            // pi 的其他事件（回合开始之类）不显示，也不交给 Claude Code 那一套去认。
            return matches!(kind, "agent_start" | "agent_settled" | "turn_start" | "turn_end" | "message_start" | "message_update");
        }
        let text_of = |content: Option<&Value>| -> String {
            content.and_then(Value::as_array).into_iter().flatten().filter_map(|part| part.get("text")?.as_str()).collect::<Vec<_>>().join("\n")
        };
        let file = self.log.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match kind {
            "session" => {
                if let Some(time) = clock(value) {
                    self.timestamp = time.timestamp_micros();
                }
                self.pi_push(out, Kind::Note, "", t!("Session started: pi", "会话开始：pi").to_string(), 1, None);
            }
            "message_end" => {
                let message = &value["message"];
                if message.get("role").and_then(Value::as_str) != Some("assistant") {
                    return true;
                }
                self.pi_clock(message.get("timestamp").and_then(Value::as_i64));
                self.pi_model("main", message.get("model").and_then(Value::as_str).unwrap_or_default(), out);
                let said = text_of(message.get("content"));
                if !said.trim().is_empty() {
                    self.pi_push(out, Kind::Say, "main", said, SAY_LINES, None);
                }
                if let Some(error) = message.get("errorMessage").and_then(Value::as_str) {
                    self.pi_push(out, Kind::Failure, "main", tf!("model error: {error}", "模型出错：{error}"), OUTPUT_LINES, None);
                }
            }
            // 研究者在界面里写给监督者的话，由 `veriport drive` 记进来。
            "veriport_user" => {
                self.pi_clock(value.get("at").and_then(Value::as_i64));
                let text = value.get("text").and_then(Value::as_str).unwrap_or_default().to_string();
                match value.get("how").and_then(Value::as_str) {
                    Some("failed") => self.pi_push(out, Kind::Failure, "researcher", tf!("not delivered: {text}", "没有送到：{text}"), SAY_LINES, None),
                    _ => self.pi_push(out, Kind::Say, "researcher", text, SAY_LINES, None),
                }
            }
            "tool_execution_start" => {
                let name = value.get("toolName").and_then(Value::as_str).unwrap_or_default();
                let id = value.get("toolCallId").and_then(Value::as_str).unwrap_or_default();
                let (text, summary) = pi_call(name, &value["args"]);
                self.pi_push(out, Kind::Call, "main", text, OUTPUT_LINES, Some((pi_tool(name), summary, (file, id.to_string()))));
            }
            "tool_execution_end" => {
                let name = value.get("toolName").and_then(Value::as_str).unwrap_or_default();
                let id = value.get("toolCallId").and_then(Value::as_str).unwrap_or_default();
                let text = text_of(value.pointer("/result/content"));
                let failed = value.get("isError").and_then(Value::as_bool).unwrap_or(false);
                let summary = pi_summary(&text);
                self.pi_push(out, pi_outcome(failed, &text), "main", text, OUTPUT_LINES, Some((pi_tool(name), summary, (file, id.to_string()))));
            }
            "tool_execution_update" => {
                let before = out.len();
                let second = value.pointer("/args/cwd").and_then(Value::as_str).is_some_and(|dir| self.is_second(dir));
                let details = &value["partialResult"]["details"];
                let Some(role) = details.get("role").and_then(Value::as_str) else { return true };
                self.pi_clock(details.get("at").and_then(Value::as_i64));
                let field = |key: &str| details.get(key).and_then(Value::as_str).unwrap_or_default();
                let delegation = value["toolCallId"].as_str().unwrap_or_default();
                let key = (file, format!("{delegation}:{role}:{}", field("id")));
                match details.get("kind").and_then(Value::as_str) {
                    Some("say") => {
                        self.pi_model(role, field("model"), out);
                        self.pi_push(out, Kind::Say, role, field("text").to_string(), SAY_LINES, None);
                    }
                    Some("result") => {
                        let failed = details.get("isError").and_then(Value::as_bool).unwrap_or(false);
                        let (text, summary) = (field("text").to_string(), pi_summary(field("text")));
                        self.pi_push(out, pi_outcome(failed, &text), role, text, OUTPUT_LINES, Some((pi_tool(field("tool")), summary, key)));
                    }
                    Some("call") => {
                        let (text, summary) = pi_call(field("tool"), &details["args"]);
                        self.pi_push(out, Kind::Call, role, text, OUTPUT_LINES, Some((pi_tool(field("tool")), summary, key)));
                    }
                    // 还没写完的话不进记录，由“正在写”文件显示。
                    Some("stream") => {}
                    // 早先的扩展只转述“工具: 参数”一行。
                    _ => self.pi_push(out, Kind::Call, role, field("call").to_string(), OUTPUT_LINES, None),
                }
                for entry in &mut out[before..] {
                    entry.second = second;
                    entry.delegation = delegation.to_string();
                }
            }
            _ => {
                let replies: Vec<&Value> = value.get("messages").and_then(Value::as_array).into_iter().flatten()
                    .filter(|message| message.get("role").and_then(Value::as_str) == Some("assistant")).collect();
                let last = replies.last();
                let failed = last.is_some_and(|message| matches!(message.get("stopReason").and_then(Value::as_str), Some("error" | "aborted")));
                let what = if failed { t!("Ended with an error", "出错结束") } else { t!("Finished", "结束") };
                let turns = replies.len();
                self.pi_push(out, if failed { Kind::Failure } else { Kind::Note }, "", tf!("{what}: {turns} turns", "{what}：{turns} 个回合"), 1, None);
                if let Some(error) = last.filter(|_| failed).and_then(|message| message.get("errorMessage")?.as_str()) {
                    self.pi_push(out, Kind::Failure, "", error.to_string(), OUTPUT_LINES, None);
                }
            }
        }
        true
    }

    /// 一次委派有几千条更新，目录只查一次。
    fn is_second(&mut self, dir: &str) -> bool {
        *self.places.entry(dir.to_string()).or_insert_with(|| crate::shadow::is_second(Path::new(dir)))
    }

    /// pi 的时间是毫秒；没有带时间的事件沿用上一条的。
    fn pi_clock(&mut self, millis: Option<i64>) {
        if let Some(millis) = millis.filter(|millis| *millis > 0) {
            self.timestamp = millis * 1000;
        }
    }

    /// 每个角色第一次出现时说明用的是哪个模型，换了再说一次；监督者第一次不说。
    fn pi_model(&mut self, who: &str, model: &str, out: &mut Vec<Entry>) {
        let known = self.models.get(who).map(String::as_str);
        if model.is_empty() || known == Some(model) {
            return;
        }
        if known.is_some() || who != "main" {
            self.pi_push(out, Kind::Note, who, tf!("model {model}", "模型 {model}"), 1, None);
        }
        self.models.insert(who.to_string(), model.to_string());
    }

    fn pi_push(&mut self, out: &mut Vec<Entry>, kind: Kind, who: &str, text: String, limit: usize, call: Option<(&str, String, (String, String))>) {
        let mut entry = Entry::note(kind, strip_ansi(&text).trim_matches('\n').to_string());
        entry.who = who.to_string();
        entry.timestamp = self.timestamp;
        entry.at = chrono::DateTime::from_timestamp_micros(self.timestamp)
            .filter(|_| self.timestamp > 0)
            .map(|time| time.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
            .unwrap_or_default();
        entry.limit = limit;
        if let Some((tool, summary, key)) = call {
            entry.tool = tool.to_string();
            entry.summary = summary;
            entry.key = (!key.1.is_empty() && !key.1.ends_with(':')).then_some(key);
        }
        out.push(entry);
    }
}

/// Claude Code 的一次委派是不是交给第二个实现的：工作流要求在说明里写出它做事的目录。
fn for_second(role: &str, description: &Value) -> bool {
    role.ends_with("implementer") && description.as_str().is_some_and(|what| what.contains("-shadow"))
}

/// 界面按 Claude Code 的工具名分类显示，pi 的工具换成对应的名字。
fn pi_tool(name: &str) -> &str {
    match name {
        "read" => "Read",
        "write" => "Write",
        "edit" => "Edit",
        "bash" => "Bash",
        "powershell" => "PowerShell",
        "grep" => "Grep",
        "find" | "ls" => "Glob",
        "veriport_role" => "Agent",
        other => other,
    }
}

/// 一次调用写成终端里的样子，以及一行摘要。
fn pi_call(name: &str, args: &Value) -> (String, String) {
    let field = |key: &str| args.get(key).and_then(Value::as_str);
    if let Some(command) = field("command") {
        return (format!("$ {command}"), command.to_string());
    }
    if let (Some(role), "veriport_role") = (field("role"), name) {
        let who = crate::events::actor_label(role);
        let head = tf!("→ {who}  {}", "→ 交给{who}：{}", field("description").unwrap_or_default());
        return (format!("{head}\n{}", field("task").unwrap_or_default()), head);
    }
    let detail = ["path", "pattern"].iter().find_map(|key| field(key)).unwrap_or_default();
    (format!("{name} {detail}"), detail.to_string())
}

fn pi_outcome(failed: bool, text: &str) -> Kind {
    match (failed, text.starts_with("veriport")) {
        (false, _) => Kind::Output,
        // 防护拦下的调用和普通的失败分开。
        (true, true) => Kind::Denied,
        (true, false) => Kind::Failure,
    }
}

fn pi_summary(text: &str) -> String {
    let first = text.lines().find(|line| !line.trim().is_empty()).unwrap_or_default().trim();
    if first.starts_with(['{', '[']) || first.len() > 240 {
        return tf!("{} lines of output", "输出 {} 行", text.lines().count());
    }
    first.to_string()
}

/// 从结构化结果中提取文件行数、匹配数等。保留原文给展开视图，避免把 JSON 当作摘要。
fn result_summary(value: &Value, text: &str) -> String {
    let result = &value["toolUseResult"];
    if let Some(n) = result.pointer("/file/numLines").and_then(Value::as_u64) {
        return tf!("{n} lines", "{n} 行");
    }
    if let Some(n) = result.get("numFiles").and_then(Value::as_u64) {
        return tf!("{n} files", "{n} 个文件");
    }
    if let Some(msg) = result.get("message").and_then(Value::as_str) {
        return msg.to_string();
    }
    let first = text.lines().find(|s| !s.trim().is_empty()).unwrap_or_default().trim();
    if first.starts_with(['{', '[']) || first.len() > 240 {
        return tf!("{} lines of output", "输出 {} 行", text.lines().count());
    }
    first.to_string()
}

fn blocks(value: &Value) -> impl Iterator<Item = &Value> {
    value.pointer("/message/content").and_then(Value::as_array).into_iter().flatten()
}

/// 消息的时间换成本地时间；记录里两种字段名都出现过。
fn clock(value: &Value) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    ["timestamp", "written_at"]
        .iter()
        .find_map(|key| chrono::DateTime::parse_from_rfc3339(value.get(key)?.as_str()?).ok())
}

/// 命令直接写成命令行的样子，其他工具写成“名字 参数”。
fn call_text(block: &Value) -> String {
    let name = block.get("name").and_then(Value::as_str).unwrap_or_default();
    let input = |key: &str| block.pointer(&format!("/input/{key}")).and_then(Value::as_str);
    if let Some(command) = input("command") {
        return format!("$ {command}");
    }
    if let Some(role) = input("subagent_type") {
        let name = crate::events::actor_label(role.rsplit(':').next().unwrap_or(role));
        return tf!("→ {name}  {}", "→ 交给{name}：{}", input("description").unwrap_or_default());
    }
    if name == "SubagentHandback" {
        if let Some(message) = input("message") {
            return tf!("Report to supervisor\n{message}", "向监督者汇报\n{message}");
        }
    }
    if name == "SendMessage" {
        let to = input("to").or_else(|| input("recipient")).unwrap_or_default();
        let message = input("message").or_else(|| input("content")).or_else(|| input("summary")).unwrap_or_default();
        return format!("SendMessage → {to}\n{message}");
    }
    let detail = ["file_path", "path", "pattern", "url", "query", "description", "prompt"].iter().find_map(|key| input(key)).unwrap_or_default();
    format!("{name} {detail}")
}

/// 工具返回的内容：一段文字，或者一组文字块。
fn result_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| part.get("text").or_else(|| part.get("tool_name")).and_then(Value::as_str).unwrap_or(t!("[image]", "[图片]")))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 角色交回的报告。Claude Code 在前后各加了一段给主会话看的说明（报告整体缩进两格，
/// 后面跟着编号和用量），监督的人不需要看。
pub(crate) fn report_only(text: &str) -> String {
    let body = match text.split_once('\n') {
        Some((first, rest)) if first.starts_with("[Subagent hand-back]") => rest,
        _ => text,
    };
    body.lines()
        .take_while(|line| !line.starts_with("agentId: ") && !line.starts_with("<usage>"))
        .map(|line| line.strip_prefix("  ").unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn new_lines_are_read_once_and_half_written_ones_wait() {
        crate::lang::set_for_thread(crate::lang::Lang::En);
        let path = std::env::temp_dir().join(format!("veriport-transcript-{}.jsonl", std::process::id()));
        let _ = fs::remove_file(&path);
        let mut follower = Follower::new(&path);
        assert_eq!(follower.poll(), (vec![], false), "还没有记录文件");
        let mut file = fs::File::create(&path).unwrap();
        writeln!(file, r#"{{"type":"assistant","timestamp":"2026-12-24T07:34:18.282Z","message":{{"content":[{{"type":"text","text":"line one\nline two"}},{{"type":"tool_use","id":"t1","name":"Agent","input":{{"subagent_type":"veriport:profiler","description":"Profile it"}}}}]}}}}"#).unwrap();
        let sub = r#"{"type":"assistant","parent_tool_use_id":"t1","message":{"content":[{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"ls -l"}}]}}"#;
        file.write_all(&sub.as_bytes()[..40]).unwrap();
        let (lines, _) = follower.poll();
        let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
        assert_eq!(texts, ["line one", "line two", "→ profiler  Profile it"]);
        assert!(!lines[0].at.is_empty() && lines[1].at.is_empty());
        // 半行补全之后才出现，并且知道是哪个角色；读过的不再出现。
        writeln!(file, "{}", &sub[40..]).unwrap();
        let (lines, _) = follower.poll();
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].kind, lines[0].who.as_str(), lines[0].text.as_str()), (Kind::Call, "profiler", "$ ls -l"));
        assert_eq!(follower.poll(), (vec![], false));
        fs::remove_file(&path).unwrap();
    }

    #[test]
    fn long_output_is_cut_and_errors_stand_out() {
        crate::lang::set_for_thread(crate::lang::Lang::En);
        let mut follower = Follower::default();
        let mut lines = Vec::new();
        let long: String = (0..100).map(|n| format!("row {n}\n")).collect();
        follower.read(&serde_json::json!({"type":"user","message":{"content":[{"type":"tool_result","content":long}]}}), &mut lines);
        assert_eq!(lines.len(), OUTPUT_LINES + 1);
        assert_eq!(lines.last().unwrap().text, "… 86 more lines");
        lines.clear();
        let failed = serde_json::json!({"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":[{"type":"text","text":"\u{1b}[31mboom\u{1b}[0m"}]}]}});
        follower.read(&failed, &mut lines);
        assert_eq!((lines[0].kind, lines[0].text.as_str()), (Kind::Failure, "boom"));
        lines.clear();
        follower.read(&serde_json::json!({"type":"system","subtype":"thinking_tokens"}), &mut lines);
        assert!(lines.is_empty());
        // 角色交回的只留报告本身。
        follower.roles.insert("t9".into(), "perf".into());
        let back = "[Subagent hand-back] The text below is ...\n  first\n    indented\nagentId: a1 (use SendMessage)\n<usage>subagent_tokens: 1\ntool_uses: 1</usage>";
        follower.read(&serde_json::json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t9","content":back}]}}), &mut lines);
        assert_eq!(lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(), ["first", "  indented"]);
        lines.clear();
        // 每个角色第一次出现时说明用的是哪个模型，之后不重复。
        let said = serde_json::json!({"type":"assistant","parent_tool_use_id":"t9","message":{"model":"b/code","content":[{"type":"text","text":"hi"}]}});
        follower.read(&said, &mut lines);
        follower.read(&said, &mut lines);
        assert_eq!(lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(), ["model b/code", "hi", "hi"]);
    }
    #[test]
    fn the_second_implementation_is_told_apart_from_the_first() {
        let mut follower = Follower::default();
        let mut read = |value: Value| {
            let mut out = Vec::new();
            follower.read_entries(&value, &mut out);
            out.into_iter().filter(|entry| entry.kind == Kind::Say).map(|entry| entry.second).collect::<Vec<_>>()
        };
        for (dir, second) in [("/w/tool-rs", false), ("/w/tool-rs-shadow", true), ("/w/tool-rs-M1", false), ("/w/tool-rs-shadow-M1", true)] {
            let pi = serde_json::json!({"type":"tool_execution_update","toolCallId":"c1","toolName":"veriport_role","args":{"cwd":dir},"partialResult":{"details":{"role":"implementer","kind":"say","text":"done"}}});
            assert_eq!(read(pi), [second], "{dir}");
            let call = serde_json::json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":dir,"name":"Agent","input":{"subagent_type":"veriport:implementer","description":format!("M1 in {dir}"),"prompt":""}}]}});
            read(call);
            let said = serde_json::json!({"type":"assistant","parent_tool_use_id":dir,"message":{"content":[{"type":"text","text":"done"}]}});
            assert_eq!(read(said), [second], "{dir}");
        }
    }

    #[test]
    fn a_pi_run_shows_the_supervisor_and_every_role_from_one_log() {
        crate::lang::set_for_thread(crate::lang::Lang::En);
        let mut follower = Follower::new(Path::new("run.jsonl"));
        let mut entries = Vec::new();
        let update = |details: Value| serde_json::json!({"type":"tool_execution_update","toolCallId":"c1","toolName":"veriport_role","args":{},"partialResult":{"content":[],"details":details}});
        for value in [
            serde_json::json!({"type":"session","version":3,"id":"s1","timestamp":"2026-12-26T03:47:42.384Z","cwd":"/w"}),
            serde_json::json!({"type":"turn_start"}),
            serde_json::json!({"type":"message_end","message":{"role":"assistant","model":"d/flash","timestamp":1798256862411i64,
                "content":[{"type":"text","text":"Profiling first."},{"type":"toolCall","id":"c1","name":"veriport_role","arguments":{}}]}}),
            serde_json::json!({"type":"tool_execution_start","toolCallId":"c1","toolName":"veriport_role",
                "args":{"role":"profiler","description":"Profile it","task":"Read the script.","cwd":"/w/p"}}),
            update(serde_json::json!({"role":"profiler","at":1798256870000i64,"kind":"call","id":"k1","tool":"bash","args":{"command":"wc -l x"},"call":"bash: wc -l x","calls":1})),
            update(serde_json::json!({"role":"profiler","at":1798256871000i64,"kind":"result","id":"k1","tool":"bash","isError":false,"text":"12 x\n"})),
            update(serde_json::json!({"role":"profiler","at":1798256872000i64,"kind":"call","id":"k2","tool":"read","args":{"path":"holdout/a"},"call":"read: holdout/a","calls":2})),
            update(serde_json::json!({"role":"profiler","at":1798256873000i64,"kind":"result","id":"k2","tool":"read","isError":true,"text":"veriport: holdout data is not visible"})),
            update(serde_json::json!({"role":"profiler","at":1798256874000i64,"kind":"say","text":"Done.","model":"d/flash"})),
            // 早先的扩展只转述一行。
            update(serde_json::json!({"role":"profiler","call":"bash: ls","calls":3})),
            serde_json::json!({"type":"tool_execution_end","toolCallId":"c1","toolName":"veriport_role","result":{"content":[{"type":"text","text":"Report: 12 lines."}]},"isError":false}),
            serde_json::json!({"type":"agent_end","messages":[{"role":"user"},{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"All done."}]}]}),
        ] {
            follower.read_entries(&value, &mut entries);
        }
        let seen: Vec<(Kind, &str, &str, &str)> = entries.iter().map(|entry| (entry.kind, entry.who.as_str(), entry.tool.as_str(), entry.text.lines().next().unwrap_or_default())).collect();
        assert_eq!(seen, [
            (Kind::Note, "", "", "Session started: pi"),
            (Kind::Say, "main", "", "Profiling first."),
            (Kind::Call, "main", "Agent", "→ profiler  Profile it"),
            (Kind::Call, "profiler", "Bash", "$ wc -l x"),
            (Kind::Output, "profiler", "Bash", "12 x"),
            (Kind::Call, "profiler", "Read", "read holdout/a"),
            (Kind::Denied, "profiler", "Read", "veriport: holdout data is not visible"),
            (Kind::Note, "profiler", "", "model d/flash"),
            (Kind::Say, "profiler", "", "Done."),
            (Kind::Call, "profiler", "", "bash: ls"),
            (Kind::Output, "main", "Agent", "Report: 12 lines."),
            (Kind::Note, "", "", "Finished: 1 turns"),
        ]);
        // 调用和它的结果按编号配成一对；不同角色的编号互不相干。
        assert_eq!(entries[3].key, entries[4].key);
        assert_eq!(entries[2].key, entries[10].key);
        assert_ne!(entries[3].key, entries[5].key);
        assert!(entries[9].key.is_none());
        // 派工的那一条带着交给角色的任务；时间取自事件。
        assert!(entries[2].text.contains("Read the script."));
        assert!(entries[3].timestamp > entries[1].timestamp && !entries[3].at.is_empty());
    }

}
