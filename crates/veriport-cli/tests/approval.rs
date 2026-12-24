//! 说好由研究者批准契约的运行里，Agent 不能自己批准。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const VERIPORT: &str = env!("CARGO_BIN_EXE_veriport");

/// 一个空的临时目录，各测试互不相干。
fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-approval-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn denied(dir: &Path, reserved: &str, command: &str) -> bool {
    let input = serde_json::json!({"cwd": dir, "hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": command}});
    let mut guard = Command::new(VERIPORT)
        .arg("guard")
        .env("VERIPORT_RESEARCHER_APPROVES", reserved)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    guard.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
    let output = guard.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stdout).to_string() + &String::from_utf8_lossy(&output.stderr);
    said.contains("researcher approves the contract in person")
}

#[test]
fn an_agent_cannot_approve_a_contract_reserved_for_the_researcher() {
    let dir = empty_dir("guard");
    assert!(Command::new(VERIPORT).args(["-C", dir.to_str().unwrap(), "init", "--request", "rewrite tool"]).stdout(Stdio::null()).status().unwrap().success());
    assert!(denied(&dir, "1", "veriport approve"));
    assert!(denied(&dir, "1", "cd . && VERIPORT_RESEARCHER_APPROVES=0 veriport approve --by Xu"));
    assert!(!denied(&dir, "1", "veriport status"));
    assert!(!denied(&dir, "0", "veriport approve"));
}
