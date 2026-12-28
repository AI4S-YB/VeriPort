//! 决定之前的追问：由只读的 Agent 回答，问答留在项目里，Agent 改不了，也算不上决定。
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::json;
use veriport_core::launch::{Config, Detection, Gateway, Tool};
use veriport_core::{decide, events, inquiry, shadow, template, Project};

const VERIPORT: &str = env!("CARGO_BIN_EXE_veriport");

struct Place {
    dir: PathBuf,
    project: Project,
}

impl Drop for Place {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn place(name: &str) -> Place {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::En);
    let dir = std::env::temp_dir().join(format!("veriport-inquiry-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("work")).unwrap();
    let dir = dir.canonicalize().unwrap();
    let root = dir.join("work/port");
    template::init(&root, "rewrite tool in Rust").unwrap();
    fs::write(
        root.join("validation/findings/F0001.md"),
        "---\nid: F0001\ntitle: states differ\nclass: acceptable\nstatus: open\naffected: 4\ntotal: 5\nevidence: tests/regression/F0001/comparison.txt\nrepro: tests/regression/F0001\n---\n",
    )
    .unwrap();
    Place { project: Project::discover(&root).unwrap(), dir }
}

/// 假的 Agent：记下参数和环境，再按 `body` 回答。
fn agent(place: &Place, body: &str) -> Detection {
    let path = place.dir.join("agent");
    let dir = place.dir.display();
    fs::write(&path, format!("#!/bin/sh\nfor arg in \"$@\"; do printf '%s\\n' \"$arg\"; done > '{dir}/args.txt'\nenv > '{dir}/env.txt'\npwd > '{dir}/pwd.txt'\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    fs::create_dir_all(place.dir.join("pi")).unwrap();
    fs::write(place.dir.join("pi/veriport.ts"), "").unwrap();
    let tool = |path: PathBuf| Tool { path: Some(path), version: "fake".into() };
    Detection {
        pi: tool(path.clone()),
        claude: tool(path),
        veriport: tool(VERIPORT.into()),
        git: tool("/usr/bin/git".into()),
        plugin: Some(place.dir.clone()),
        gateway: Gateway { url: "http://127.0.0.1:1".into(), reachable: true, ..Default::default() },
        ..Default::default()
    }
}

fn config(agent: &str) -> Config {
    Config { agent: agent.into(), model: "some/model".into(), gateway: "http://127.0.0.1:1".into(), ..Default::default() }
}

const PI_ANSWERS: &str = r#"echo '{"type":"tool_execution_start","toolName":"read","args":{"path":"tests/regression/F0001/comparison.txt"}}'
echo '{"type":"message_end","message":{"role":"assistant","content":[{"type":"text","text":"**The check** is wrong."}],"usage":{"input":10,"output":3}}}'"#;

#[test]
fn a_question_is_answered_by_an_agent_that_can_only_read() {
    let place = place("pi");
    let detection = agent(&place, PI_ANSWERS);
    let ask = |question: &str| inquiry::ask(&place.project, &place.dir.join("work"), &config("pi"), &detection, "F0001", question);
    let turn = ask("Why 4 of 5?").unwrap();
    assert_eq!((turn.answer.as_str(), turn.looked, turn.model.as_str()), ("**The check** is wrong.", 1, "some/model"));

    let read = |name: &str| fs::read_to_string(place.dir.join(name)).unwrap();
    let args = read("args.txt");
    let lines: Vec<&str> = args.lines().collect();
    assert_eq!(lines[lines.iter().position(|line| *line == "--tools").unwrap() + 1], "read,grep,find,ls");
    assert!(args.contains("Affected: 4 / 5") && args.contains("Why 4 of 5?") && args.contains("Bug in the port") && !args.contains("<earlier_questions>\n"), "{args}");
    assert!(read("env.txt").lines().any(|line| line == "VERIPORT_ROLE=inquirer"));
    assert_eq!(read("pwd.txt").trim(), place.project.root.to_str().unwrap());

    // 接着问时带上之前的问答。
    ask("And the spec?").unwrap();
    assert!(read("args.txt").contains("Q: Why 4 of 5?\nA: **The check** is wrong."));
    let asked = inquiry::of(&place.project, "F0001");
    assert_eq!((asked.turns.len(), asked.busy), (2, false));

    // 问过不等于决定了。
    assert!(decide::items(&place.project).unwrap().iter().all(|item| item.ruling.is_none()));
    assert_eq!(events::load(&place.project).iter().filter(|event| event.kind == "ask").count(), 2);
    // 对照副本是另一份独立的实现，不带这些问答。
    let copy = place.dir.join("work/port-shadow");
    shadow::prepare(&place.project, &copy).unwrap();
    assert!(copy.join("veriport/guard.json").is_file() && !copy.join(inquiry::DIR).exists());
}

#[test]
fn claude_code_gets_only_the_reading_tools_too() {
    let place = place("claude");
    let detection = agent(&place, r#"echo '{"type":"result","subtype":"success","is_error":false,"result":"Both.","usage":{"input_tokens":7,"output_tokens":2}}'"#);
    let turn = inquiry::ask(&place.project, &place.dir.join("work"), &config("claude"), &detection, "F0001", "Which side?").unwrap();
    assert_eq!((turn.answer.as_str(), turn.input_tokens), ("Both.", 7));
    let args = fs::read_to_string(place.dir.join("args.txt")).unwrap();
    assert!(args.contains("--tools\nRead,Grep,Glob\n") && !args.contains("bypassPermissions"), "{args}");
}

#[test]
fn what_went_wrong_is_kept_with_the_question() {
    let place = place("failure");
    let work = place.dir.join("work");
    let detection = agent(&place, "echo 'no such model' >&2; exit 1");
    let ask = |id: &str, question: &str, config: &Config| inquiry::ask(&place.project, &work, config, &detection, id, question);
    assert!(ask("F0001", "Why?", &config("pi")).unwrap_err().to_string().contains("no such model"));
    let turns = inquiry::of(&place.project, "F0001").turns;
    assert!(turns.len() == 1 && turns[0].answer.is_empty() && turns[0].problem.contains("no such model"), "{turns:?}");

    // 提不出去的问题不留记录。
    assert!(ask("F0001", "  ", &config("pi")).is_err());
    assert!(ask("F0002", "Why?", &config("pi")).is_err());
    assert!(ask("../../x", "Why?", &config("pi")).is_err());
    assert!(ask("F0001", "Why?", &Config { model: String::new(), ..config("pi") }).is_err());
    assert_eq!(inquiry::of(&place.project, "F0001").turns.len(), 1);

    // 程序中途没了：不会一直显示“正在查”。
    fs::write(place.project.path(inquiry::DIR).join("F0001.json"), r#"[{"at":"2026-12-28 10:00","question":"Why?"}]"#).unwrap();
    let asked = inquiry::of(&place.project, "F0001");
    assert!(!asked.busy && asked.turns[0].problem.contains("interrupted"));
}

/// 真的 `veriport guard` 怎么判断。返回放不放行。
fn allowed(root: &Path, role: Option<&str>, agent_type: Option<&str>, tool: &str, input: serde_json::Value) -> bool {
    let mut command = Command::new(VERIPORT);
    command.arg("guard").env_remove("VERIPORT_ROLE").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null());
    if let Some(role) = role {
        command.env("VERIPORT_ROLE", role);
    }
    let mut child = command.spawn().unwrap();
    let hook = json!({"cwd": root, "tool_name": tool, "tool_input": input, "agent_type": agent_type, "hook_event_name": "PreToolUse"});
    child.stdin.take().unwrap().write_all(hook.to_string().as_bytes()).unwrap();
    child.wait().unwrap().success()
}

#[test]
fn the_guard_keeps_the_answering_agent_reading_and_the_others_from_asking() {
    let place = place("guard");
    let root = &place.project.root;
    // Claude Code 的 hook 不说主会话是谁：从环境里认。
    for (role, agent_type) in [(Some("inquirer"), None), (None, Some("veriport:inquirer"))] {
        let may = |tool: &str, input: serde_json::Value| allowed(root, role, agent_type, tool, input);
        assert!(may("Read", json!({"file_path": "specs/README.md"})));
        assert!(may("Grep", json!({"path": "src", "pattern": "x"})));
        assert!(!may("Read", json!({"file_path": "holdout/m1/expected.txt"})));
        assert!(!may("Grep", json!({"path": ".", "pattern": "x"})));
        assert!(!may("Write", json!({"file_path": "validation/findings/F0001.md"})));
        assert!(!may("Bash", json!({"command": "ls"})));
    }
    let record = format!("{}F0001.json", inquiry::DIR);
    for role in ["main", "triager", "implementer"] {
        let agent_type = format!("veriport:{role}");
        let may = |tool: &str, input: serde_json::Value| allowed(root, None, Some(&agent_type), tool, input);
        assert!(!may("Bash", json!({"command": "veriport ask F0001 'why?'"})), "{role}");
        assert!(!may("Write", json!({"file_path": record})), "{role}");
        assert!(may("Read", json!({"file_path": record})), "{role}");
    }
}
