//! 一次运行的完整记录，按终端的样子逐行给出：模型说的话、运行的命令、命令的输出、被拦下的操作。
//!
//! 运行记录可能有几十 MB，所以只读新增的部分：[`Follower`] 记住读到哪里，
//! 每次 [`Follower::poll`] 返回上次之后多出来的行。

use std::collections::BTreeMap;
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

/// 跟着一份运行记录往下读。
#[derive(Debug, Default)]
pub struct Follower {
    log: PathBuf,
    offset: u64,
    /// 还没有写完的最后半行。
    partial: Vec<u8>,
    /// Agent 工具调用的编号 → 角色名。
    roles: BTreeMap<String, String>,
    /// 角色名 → 它的消息来自哪个模型。
    models: BTreeMap<String, String>,
}

impl Follower {
    pub fn new(log: &Path) -> Self {
        Self { log: log.to_path_buf(), ..Default::default() }
    }

    /// 上次之后多出来的行。第二项为真表示还有没读完的，应当马上再调用一次。
    pub fn poll(&mut self) -> (Vec<Line>, bool) {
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
                self.read(&value, &mut lines);
            }
        }
        (lines, self.offset < size)
    }

    fn read(&mut self, value: &Value, out: &mut Vec<Line>) {
        let who = match value.get("parent_tool_use_id").and_then(Value::as_str) {
            None => "main".to_string(),
            Some(parent) => self.roles.get(parent).cloned().unwrap_or_else(|| "agent".to_string()),
        };
        let at = clock(value);
        let mut push = |kind: Kind, who: &str, text: &str, limit: usize| {
            let text = strip_ansi(text);
            let all: Vec<&str> = text.trim_matches('\n').lines().collect();
            for (index, line) in all.iter().take(limit).enumerate() {
                let mut line = line.trim_end().to_string();
                if line.chars().count() > LINE_CHARS {
                    line = line.chars().take(LINE_CHARS).collect::<String>() + "…";
                }
                out.push(Line { kind, who: who.to_string(), at: if index == 0 { at.clone() } else { String::new() }, text: line });
            }
            if all.len() > limit {
                let more = tf!("… {} more lines", "… 还有 {} 行", all.len() - limit);
                out.push(Line { kind, who: who.to_string(), at: String::new(), text: more });
            }
        };
        match value.get("type").and_then(Value::as_str).unwrap_or_default() {
            "system" => match value.get("subtype").and_then(Value::as_str).unwrap_or_default() {
                "init" => {
                    let model = value.get("model").and_then(Value::as_str).unwrap_or_default();
                    let version = value.get("claude_code_version").and_then(Value::as_str).unwrap_or_default();
                    push(Kind::Note, "", &tf!("Session started: Claude Code {version}, model {model}", "会话开始：Claude Code {version}，模型 {model}"), 1);
                }
                "permission_denied" => {
                    let tool = value.get("tool_name").and_then(Value::as_str).unwrap_or_default();
                    let message = value.get("message").and_then(Value::as_str).unwrap_or_default();
                    push(Kind::Denied, &who, &tf!("not permitted  {tool}: {message}", "未获许可　{tool}：{message}"), 3);
                }
                _ => {}
            },
            "assistant" => {
                // 各角色可以用不同的模型：第一次出现时说明，取自服务方返回的消息，不是配置。
                let model = value.pointer("/message/model").and_then(Value::as_str).unwrap_or_default();
                let known = self.models.get(&who).map(String::as_str);
                if !model.is_empty() && !model.starts_with('<') && known != Some(model) {
                    if known.is_some() || who != "main" {
                        push(Kind::Note, &who, &tf!("model {model}", "模型 {model}"), 1);
                    }
                    self.models.insert(who.clone(), model.to_string());
                }
                for block in blocks(value) {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => push(Kind::Say, &who, block.get("text").and_then(Value::as_str).unwrap_or_default(), SAY_LINES),
                        Some("tool_use") => {
                            let role = block.pointer("/input/subagent_type").and_then(Value::as_str);
                            if let (Some(id), Some(role)) = (block.get("id").and_then(Value::as_str), role) {
                                self.roles.insert(id.to_string(), role.rsplit(':').next().unwrap_or(role).to_string());
                            }
                            push(Kind::Call, &who, &call_text(block), OUTPUT_LINES);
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
                    push(if failed { Kind::Failure } else { Kind::Output }, &who, &text, OUTPUT_LINES);
                }
            }
            "result" => {
                let failed = value.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                let turns = value.get("num_turns").and_then(Value::as_u64).unwrap_or(0);
                let minutes = value.get("duration_ms").and_then(Value::as_f64).unwrap_or(0.0) / 60000.0;
                let what = if failed { t!("Ended with an error", "出错结束") } else { t!("Finished", "结束") };
                push(if failed { Kind::Failure } else { Kind::Note }, "", &tf!("{what}: {turns} turns, {minutes:.1} min", "{what}：{turns} 个回合，{minutes:.1} 分钟"), 1);
                if failed {
                    push(Kind::Failure, "", value.get("result").and_then(Value::as_str).unwrap_or_default(), OUTPUT_LINES);
                }
            }
            _ => {}
        }
    }
}

fn blocks(value: &Value) -> impl Iterator<Item = &Value> {
    value.pointer("/message/content").and_then(Value::as_array).into_iter().flatten()
}

/// 消息的时间换成本地时间；记录里两种字段名都出现过。
fn clock(value: &Value) -> String {
    ["timestamp", "written_at"]
        .iter()
        .find_map(|key| chrono::DateTime::parse_from_rfc3339(value.get(key)?.as_str()?).ok())
        .map(|at| at.with_timezone(&chrono::Local).format("%H:%M:%S").to_string())
        .unwrap_or_default()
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
    let detail = ["file_path", "path", "pattern", "url", "query", "description", "prompt"].iter().find_map(|key| input(key)).unwrap_or_default();
    format!("{name} {detail}")
}

/// 工具返回的内容：一段文字，或者一组文字块。
fn result_text(block: &Value) -> String {
    match block.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .map(|part| part.get("text").and_then(Value::as_str).unwrap_or(t!("[image]", "[图片]")))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// 角色交回的报告。Claude Code 在前后各加了一段给主会话看的说明（报告整体缩进两格，
/// 后面跟着编号和用量），监督的人不需要看。
fn report_only(text: &str) -> String {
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
}
