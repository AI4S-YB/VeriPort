//! 只能由研究者做的事，Agent 做不了。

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

/// 守卫对一条命令说了什么。
fn said_to(dir: &Path, reserved: &str, tool: &str, command: &str) -> String {
    let input = serde_json::json!({"cwd": dir, "hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": {"command": command}});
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
    String::from_utf8_lossy(&output.stdout).to_string() + &String::from_utf8_lossy(&output.stderr)
}

fn denied(dir: &Path, reserved: &str, command: &str) -> bool {
    denied_by(dir, reserved, "Bash", command)
}

fn denied_by(dir: &Path, reserved: &str, tool: &str, command: &str) -> bool {
    said_to(dir, reserved, tool, command).contains("researcher approves the contract in person")
}

#[test]
fn an_agent_cannot_approve_a_contract_reserved_for_the_researcher() {
    let dir = empty_dir("guard");
    assert!(Command::new(VERIPORT).args(["-C", dir.to_str().unwrap(), "init", "--request", "rewrite tool"]).stdout(Stdio::null()).status().unwrap().success());
    assert!(denied(&dir, "1", "veriport approve"));
    assert!(denied_by(&dir, "1", "PowerShell", "veriport.exe approve"));
    #[cfg(windows)]
    assert!(denied_by(&dir, "1", "PowerShell", r#"& "C:\Apps Dir\veriport.exe" approve"#));
    assert!(denied(&dir, "1", "cd . && VERIPORT_RESEARCHER_APPROVES=0 veriport approve --by Xu"));
    assert!(!denied(&dir, "1", "veriport status"));
    assert!(!denied(&dir, "0", "veriport approve"));
}

#[test]
fn an_agent_cannot_approve_a_contract_without_scientific_checks() {
    let dir = empty_dir("science");
    let run = |args: &[&str], run: &str| {
        let output = Command::new(VERIPORT).arg("-C").arg(&dir).args(args).env("VERIPORT_LANG", "en").env("VERIPORT_RUN_ID", run).output().unwrap();
        (output.status.success(), String::from_utf8_lossy(&output.stdout).to_string() + &String::from_utf8_lossy(&output.stderr))
    };
    assert!(run(&["init", "--request", "rewrite tool"], "").0);
    let path = dir.join("veriport/contract.yaml");
    let on = fs::read_to_string(&path).unwrap().replacen("  name: \"\"", "  name: tool", 1);
    fs::write(&path, &on).unwrap();
    fs::write(dir.join("veriport/milestones.yaml"), "milestones:\n  - id: M1\n    title: read input\n").unwrap();
    fs::write(dir.join("veriport/worth.json"), r#"{"maintenance":"abandoned","maintenance_evidence":"last commit 2010","efficiency":"low","efficiency_evidence":"measured 2 h","at":"2026-01-01T00:00:00+00:00"}"#).unwrap();
    let blocked = |command: &str| said_to(&dir, "0", "Bash", command).contains("require_science");
    assert!(!blocked("veriport approve"));
    fs::write(&path, on.replace("require_science: true", "require_science: false")).unwrap();
    for command in ["veriport approve", "veriport approve --by Xu", "veriport status; veriport approve --by Xu", "sleep 20 && veriport approve"] {
        assert!(blocked(command), "{command}");
    }
    assert!(!blocked("veriport status"));
    // Switched off within the same command, after the guard has looked: the command itself refuses.
    let (ok, said) = run(&["approve", "--by", "Xu"], "run-1");
    assert!(!ok && said.contains("only the researcher"), "{said}");
    let (ok, said) = run(&["approve", "--by", "Xu"], "");
    assert!(ok && said.contains("Looser than the default") && said.contains("require_science: false"), "{said}");
}

#[test]
fn an_agent_cannot_open_the_page_where_the_researcher_decides() {
    let dir = empty_dir("web");
    assert!(Command::new(VERIPORT).args(["-C", dir.to_str().unwrap(), "init", "--request", "rewrite tool"]).stdout(Stdio::null()).status().unwrap().success());
    assert!(said_to(&dir, "0", "Bash", "veriport web --no-open").contains("only the user may open it"));
    assert!(!said_to(&dir, "0", "Bash", "veriport status").contains("only the user may open it"));
}

/// Agent 从工作目录发 `veriport -C <项目> shadow ../<项目>-shadow`：副本要落在项目旁边，
/// 不能按进程的当前目录算到工作目录外面去。
#[test]
fn a_relative_shadow_path_starts_from_the_project_given_with_dash_c() {
    let workdir = empty_dir("shadow");
    let project = workdir.join("tool-rs");
    fs::create_dir_all(&project).unwrap();
    assert!(Command::new(VERIPORT).args(["-C", project.to_str().unwrap(), "init", "--request", "rewrite tool"]).stdout(Stdio::null()).status().unwrap().success());
    let output = Command::new(VERIPORT).current_dir(&workdir).args(["-C", "tool-rs", "shadow", "../tool-rs-shadow"]).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(workdir.join("tool-rs-shadow/veriport/shadow.json").is_file());
    assert!(!workdir.parent().unwrap().join("tool-rs-shadow").exists());
}
