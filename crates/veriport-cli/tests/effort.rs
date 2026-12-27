//! hook 入口：没有放行的委派不算交出去了，角色的一次调用到点之后只能交代情况。
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn veriport() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_veriport"));
    command.env_remove("VERIPORT_LANG");
    command
}

fn project(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-effort-cli-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let root = dir.canonicalize().unwrap().join("tool-rs");
    assert!(veriport().arg("-C").arg(&root).args(["init", "--request", "rewrite tool"]).output().unwrap().status.success());
    root
}

/// 返回（退出码，标准错误）。
fn guard(input: serde_json::Value, env: &[(&str, &str)]) -> (i32, String) {
    let mut child = veriport().arg("guard").envs(env.iter().copied()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.to_string().as_bytes()).unwrap();
    let output = child.wait_with_output().unwrap();
    (output.status.code().unwrap(), String::from_utf8_lossy(&output.stderr).into_owned())
}

fn events(root: &Path) -> String {
    fs::read_to_string(root.join("veriport/events.jsonl")).unwrap()
}

#[test]
fn a_role_agent_out_of_time_can_only_hand_over() {
    let root = project("time");
    let call = |id: &str, minutes: &str| {
        let input = serde_json::json!({"cwd": root, "tool_name": "Bash", "tool_input": {"command": "ls src"}, "hook_event_name": "PreToolUse", "agent_type": "veriport:implementer", "agent_id": id});
        guard(input, &[("VERIPORT_ROLE_MINUTES", minutes)])
    };
    let id = |name: &str| format!("test-{}-{name}", std::process::id());
    let slow = id("slow");
    assert_eq!(call(&slow, "0.02").0, 0, "第一次调用开始计时");
    std::thread::sleep(std::time::Duration::from_millis(2300));
    let (code, reason) = call(&slow, "0.02");
    assert_eq!(code, 2);
    assert!(reason.contains("hand-off"), "{reason}");
    // 另一次调用重新计时；0 表示不限；主会话没有编号，不受影响。
    assert_eq!(call(&id("next"), "0.02").0, 0);
    assert_eq!(call(&slow, "0").0, 0);
    let main = serde_json::json!({"cwd": root, "tool_name": "Bash", "tool_input": {"command": "ls src"}});
    assert_eq!(guard(main, &[("VERIPORT_ROLE_MINUTES", "0.0001")]).0, 0);
}

#[test]
fn a_refused_delegation_is_logged_as_refused() {
    let root = project("refused");
    let contract = root.join("veriport/contract.yaml");
    fs::write(&contract, fs::read_to_string(&contract).unwrap().replace("max_iterations: 0", "max_iterations: 1")).unwrap();
    let ask = |event: &str| serde_json::json!({"cwd": root, "tool_name": "Agent", "tool_input": {"subagent_type": "veriport:implementer", "description": "Implement M1", "model": "x"}, "hook_event_name": event});
    assert_eq!(guard(ask("PreToolUse"), &[]).0, 0);
    assert!(events(&root).contains("Delegated to implementer"));
    assert!(veriport().arg("-C").arg(&root).arg("tick").output().unwrap().status.success());
    // 选过角色模型的运行也一样要拦下。
    let (code, reason) = guard(ask("PreToolUse"), &[("VERIPORT_ROLE_MODELS", "1")]);
    assert_eq!(code, 2, "{reason}");
    assert!(reason.contains("budget of 1"), "{reason}");
    assert_eq!(events(&root).matches("Delegated to implementer").count(), 1);
    assert!(events(&root).contains("Blocked: implementer"));
    assert_eq!(guard(ask("PostToolUse"), &[]).0, 0);
}
