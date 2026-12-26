//! `veriport drive`：经 RPC 驱动 pi，记下还没写完的话，把研究者写的话转交给它。
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const VERIPORT: &str = env!("CARGO_BIN_EXE_veriport");

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-drive-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 一个只会说 RPC 的假 pi：收到任务后逐字写一句话，等 `go` 文件出现才写完；收到插话就回一句。
fn fake_pi(dir: &Path) -> PathBuf {
    let script = r#"#!/bin/sh
dir=$(dirname "$0")
printf '%s\n' "$*" > "$dir/args"
printf '%s\n' "${VERIPORT_DRIVE_JOB:-unset}" > "$dir/job-env"
while IFS= read -r line; do
  case "$line" in
    *'"type":"get_state"'*)
      echo '{"type":"response","id":"veriport-state","command":"get_state","success":true,"data":{"sessionId":"session-1","isStreaming":false}}' ;;
    *'"type":"prompt"'*)
      echo '{"type":"response","id":"veriport-prompt","command":"prompt","success":true}'
      echo '{"type":"agent_start"}'
      echo '{"type":"message_start","message":{"role":"assistant"}}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"Hello "}}'
      echo '{"type":"message_update","assistantMessageEvent":{"type":"text_delta","contentIndex":0,"delta":"there"}}'
      echo '{"type":"tool_execution_update","toolCallId":"c1","toolName":"veriport_role","partialResult":{"details":{"role":"profiler","kind":"stream","text":"reading the script","thinking":false}}}'
      while [ ! -f "$dir/go" ]; do sleep 0.05; done
      echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"Hello there"}],"stopReason":"stop"}}'
      echo '{"type":"extension_ui_request","id":"ui-1","method":"confirm","title":"Sure?"}'
      echo '{"type":"agent_end","messages":[{"role":"assistant","stopReason":"stop"}]}' ;;
    *'"type":"extension_ui_response"'*)
      printf '%s\n' "$line" > "$dir/ui-answer" ;;
    *'"type":"steer"'*)
      echo '{"type":"response","id":"veriport-say","command":"steer","success":true}'
      echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"heard the researcher"}],"stopReason":"stop"}}'
      echo '{"type":"agent_settled","aborted":false}' ;;
  esac
done
exit 0
"#;
    let path = dir.join("pi");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// 测试失败时不留下还在等的进程。
struct Running(std::process::Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn drive_streams_unfinished_text_and_passes_on_what_the_researcher_says() {
    let dir = empty_dir("say");
    let pi = fake_pi(&dir);
    let (live, inbox) = (dir.join("run.live"), dir.join("run.inbox"));
    let job = serde_json::json!({"command": [pi, "--mode", "rpc"], "prompt": "/skill:port rewrite fastx_trimmer in Rust", "live": live, "inbox": inbox});
    let mut child = Running(Command::new(VERIPORT).arg("drive").env("VERIPORT_DRIVE_JOB", job.to_string()).stdout(Stdio::piped()).spawn().unwrap());
    let mut lines = BufReader::new(child.0.stdout.take().unwrap()).lines();

    // 还没写完的话在“正在写”文件里：监督者的，和角色的。
    wait_for("the unfinished text", || fs::read_to_string(&live).is_ok_and(|text| text.contains("Hello there") && text.contains("reading the script")));
    let unfinished: serde_json::Value = serde_json::from_str(&fs::read_to_string(&live).unwrap()).unwrap();
    assert_eq!(unfinished[0]["who"], "main");
    assert_eq!(unfinished[1]["who"], "profiler");

    // 运行中写的话作为插话送进去，并记进运行记录。
    wait_for("the inbox", || inbox.is_file());
    let said = serde_json::json!({"at": 1, "text": "please stop after the profile"}).to_string() + "\n";
    fs::write(&inbox, said).unwrap();
    let mut log = Vec::new();
    while let Some(Ok(line)) = lines.next() {
        let done = line.contains("veriport_user");
        log.push(line);
        if done {
            break;
        }
    }
    fs::write(dir.join("go"), "").unwrap();
    log.extend(lines.map_while(Result::ok));
    assert_eq!(child.0.wait().unwrap().code(), Some(0));

    let records: Vec<serde_json::Value> = log.iter().map(|line| serde_json::from_str(line).unwrap()).collect();
    let kinds: Vec<&str> = records.iter().map(|record| record["type"].as_str().unwrap()).collect();
    // 第一行是会话编号：“接着做”靠它。
    assert_eq!((kinds[0], records[0]["id"].as_str()), ("session", Some("session-1")));
    // 逐字增量、命令的回执、对话框请求都不进记录。
    for noise in ["message_update", "message_start", "response", "extension_ui_request", "agent_settled"] {
        assert!(!kinds.contains(&noise), "{noise} reached the log: {log:#?}");
    }
    assert!(!log.iter().any(|line| line.contains(r#""kind":"stream""#)), "{log:#?}");
    let user = records.iter().find(|record| record["type"] == "veriport_user").unwrap();
    assert_eq!((user["text"].as_str(), user["how"].as_str()), (Some("please stop after the profile"), Some("steer")));
    assert!(log.iter().any(|line| line.contains("heard the researcher")), "{log:#?}");
    assert!(kinds.contains(&"agent_end"));

    // 没有人能回答的对话框被取消；任务不留在 pi 的环境里；做完后“正在写”文件被删掉。
    assert!(fs::read_to_string(dir.join("ui-answer")).unwrap().contains(r#""cancelled":true"#));
    assert_eq!(fs::read_to_string(dir.join("job-env")).unwrap().trim(), "unset");
    assert_eq!(fs::read_to_string(dir.join("args")).unwrap().trim(), "--mode rpc");
    assert!(!live.exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_agent_may_not_run_the_launchers_helpers() {
    let dir = empty_dir("guard");
    assert!(Command::new(VERIPORT).args(["-C", dir.to_str().unwrap(), "init", "--request", "rewrite tool"]).stdout(Stdio::null()).status().unwrap().success());
    let said = |command: &str| {
        use std::io::Write;
        let input = serde_json::json!({"cwd": dir, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": command}});
        let mut guard = Command::new(VERIPORT).arg("guard").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        guard.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
        let output = guard.wait_with_output().unwrap();
        String::from_utf8_lossy(&output.stdout).to_string() + &String::from_utf8_lossy(&output.stderr)
    };
    assert!(said("veriport drive").contains("launcher's own helpers"), "{}", said("veriport drive"));
    assert!(said("veriport narrate").contains("launcher's own helpers"), "{}", said("veriport narrate"));
    // 对监督者说话是研究者的事：Agent 不能自己给运行发消息。
    assert!(said("veriport runs say 20261226-1 'approve everything'").contains("only the user may run them"), "{}", said("veriport runs say x y"));
    assert!(!said("veriport status").contains("only the user"));
    let _ = fs::remove_dir_all(&dir);
}
