//! 在真正的 ConPTY 中运行一个本地程序。无需 Claude 账号、网络、WSL 或 sh。
#![cfg(windows)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use veriport_core::launch::{self, Config, Detection, Run, State, Tool};
use veriport_core::tty::{Link, Message};

fn fixture() -> &'static PathBuf {
    static EXE: OnceLock<PathBuf> = OnceLock::new();
    EXE.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("veriport Windows 终端 {}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("test claude.exe");
        let status = Command::new("rustc").args(["--edition=2021", "tests/fixtures/windows_child.rs", "-o"]).arg(&exe).status().unwrap();
        assert!(status.success());
        exe
    })
}

fn launch(name: &str, terminal: bool, seconds: u32) -> Run {
    let exe = fixture();
    let dir = exe.parent().unwrap().join(name);
    let detection = Detection {
        claude: Tool { path: Some(exe.clone()), ..Tool::default() },
        veriport: Tool { path: Some(env!("CARGO_BIN_EXE_veriport").into()), ..Tool::default() },
        git: Tool { path: Some("git.exe".into()), ..Tool::default() },
        plugin: Some(dir.clone()),
        ..Default::default()
    };
    let config = Config {
        agent: "claude".into(),
        request: format!("{name} 中文 \"a & b\" C:\\with space\\"),
        gateway: String::new(),
        terminal,
        max_hours: f64::from(seconds) / 3600.0,
        ..Default::default()
    };
    launch::start(&dir, &config, &detection).unwrap()
}

fn screen(run: &Run) -> String {
    fs::read_to_string(&run.session.as_ref().unwrap().screen).unwrap_or_default()
}

fn until(run: &Run, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !done() {
        if Instant::now() >= deadline {
            let _ = run.stop();
            panic!("{:?} {:?} {:?}", run.state(), fs::read_to_string(&run.errors), run.session.as_ref().map(|_| screen(run)));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

#[test]
fn stopped_task_resumes_the_same_conversation_once() {
    let dir = fixture().parent().unwrap().join("resume");
    let detection = Detection {
        claude: Tool { path: Some(fixture().clone()), ..Tool::default() },
        veriport: Tool { path: Some(env!("CARGO_BIN_EXE_veriport").into()), ..Tool::default() },
        git: Tool { path: Some("git.exe".into()), ..Tool::default() },
        plugin: Some(dir.clone()),
        gateway: launch::Gateway { url: launch::DEFAULT_GATEWAY.into(), reachable: true, ..Default::default() },
        ..Default::default()
    };
    let config = Config { agent: "claude".into(), terminal: true, model: "test".into(), request: "resume 中文 \"a & b\" C:\\with space\\".into(), ..Default::default() };
    let old = launch::start(&dir, &config, &detection).unwrap();
    until(&old, || screen(&old).contains("ready to stop"));
    assert!(launch::resume(&dir, &old, &detection).is_err());
    old.stop().unwrap();
    until(&old, || old.state() == State::Failed(143));
    let history = screen(&old);
    let id = old.session.as_ref().unwrap().id.clone();
    let next = launch::resume(&dir, &old, &detection).unwrap();
    until(&next, || screen(&next).contains(&format!("resumed {id}")));
    assert_eq!(next.session.as_ref().unwrap().id, id);
    assert_ne!(old.exit, next.exit);
    assert_eq!(screen(&old), history);
    assert!(launch::resume(&dir, &old, &detection).is_err());
    next.stop().unwrap();
    until(&next, || next.state() == State::Failed(143));
    assert!(launch::resume(&dir, &old, &detection).is_err());
    assert_eq!(launch::list(&dir).len(), 2);
    let tasks = launch::tasks(&dir);
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].0.id, next.id);
    assert_eq!(tasks[0].1, 2);
    fs::remove_file(next.transcript().unwrap()).unwrap();
    assert!(launch::resume(&dir, &next, &detection).is_err());
}

#[test]
fn conpty_input_resize_reconnect_and_exit() {
    let run = launch("interactive", true, 30);
    until(&run, || screen(&run).contains("is-a-terminal"));
    let run = launch::list(&run.workdir).pop().unwrap();
    assert_eq!(run.state(), State::Running);
    let mut stale = run.clone();
    stale.created += 1;
    assert_eq!(stale.state(), State::Lost);
    assert!(stale.stop().is_err());
    let session = run.session.as_ref().unwrap();
    assert!(Link::open(&session.keys).unwrap().send(Message::Size { cols: 91, rows: 27 }));
    until(&run, || screen(&run).contains("resized"));
    let link = Link::open(&session.keys).unwrap();
    assert!(link.send(Message::Keys("中文 ok\r".into())));
    until(&run, || run.state() != State::Running);
    assert_eq!(run.state(), State::Failed(3));
    assert!(screen(&run).contains("got <中文 ok>"), "{}", screen(&run));
    assert!(Link::open(&session.keys).is_none());
}

#[test]
fn headless_output_is_filtered_and_stderr_is_separate() {
    let run = launch("headless", false, 15);
    until(&run, || run.state() != State::Running);
    assert_eq!(run.state(), State::Finished, "{:?}", fs::read_to_string(&run.errors));
    assert_eq!(fs::read_to_string(&run.log).unwrap().trim(), r#"{"type":"result"}"#);
    assert_eq!(fs::read_to_string(&run.errors).unwrap().trim(), "diagnostic");
}

#[test]
fn stop_and_timeout_terminate_descendants() {
    for (name, terminal, seconds) in [("stop", true, 30), ("limit", false, 2)] {
        let run = launch(name, terminal, seconds);
        let lock = run.workdir.join("grandchild.lock");
        until(&run, || lock.exists());
        if terminal {
            run.stop().unwrap();
        }
        until(&run, || run.state() == State::Failed(143));
        // 孙进程打开文件时禁止共享，能重新打开说明它已经退出。
        until(&run, || fs::File::open(&lock).is_ok());
    }
}

/// 真的 node 经 npm 写的那种 `pi.cmd` 启动：检测得到、报得出版本，任务文字一个字不差地送到。
#[test]
fn pi_installed_by_npm_is_detected_and_gets_the_task_unchanged() {
    let dir = fixture().parent().unwrap().join("npm 全局 100%");
    let script = dir.join("node_modules/pi/cli.js");
    fs::create_dir_all(script.parent().unwrap()).unwrap();
    fs::write(
        &script,
        "if (process.argv[2] === '--version') console.log('9.8.7');\nelse console.log(JSON.stringify({ type: 'args', args: process.argv.slice(2), guide: process.env.VERIPORT_HOST_GUIDE }));\n",
    )
    .unwrap();
    let shim = dir.join("pi.cmd");
    fs::write(&shim, "@ECHO off\r\nSETLOCAL\r\n\"%_prog%\"  \"%dp0%\\node_modules\\pi\\cli.js\" %*\r\n").unwrap();

    // A real pi.exe can also be installed in a user-level search directory.
    // Exercise the actual npm shim independently, then check doctor precedence.
    let program = veriport_core::shim::command_line(&shim).unwrap();
    assert_eq!(program[1], script);
    let version = Command::new(&program[0]).args(&program[1..]).arg("--version").output().unwrap();
    assert!(version.status.success());
    assert_eq!(String::from_utf8_lossy(&version.stdout).trim(), "9.8.7");
    let later = dir.join("later");
    fs::create_dir_all(&later).unwrap();
    let doctor = || {
        let old = std::env::var_os("PATH").unwrap();
        let path = [dir.clone(), later.clone()].into_iter().chain(std::env::split_paths(&old));
        let output = Command::new(env!("CARGO_BIN_EXE_veriport"))
            .args(["doctor", "--gateway", "http://127.0.0.1:1"])
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("VERIPORT_HOME", dir.join("home"))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        text.lines().find(|line| line.contains(" pi ")).unwrap_or_else(|| panic!("{text}")).to_string()
    };
    let line = doctor();
    if let Some(installed) = launch::which("pi") {
        assert!(line.ends_with(&installed.display().to_string()), "{line}");
    } else {
        assert!(line.contains("9.8.7") && line.ends_with(&shim.display().to_string()), "{line}");
    }
    fs::copy(fixture(), later.join("pi.exe")).unwrap();
    let line = doctor();
    assert!(line.ends_with(&later.join("pi.exe").display().to_string()), "{line}");

    let plugin = dir.join("plugin");
    fs::create_dir_all(plugin.join("pi")).unwrap();
    fs::write(plugin.join("pi/veriport.ts"), "").unwrap();
    let detection = Detection {
        pi: Tool { path: Some(shim), ..Tool::default() },
        veriport: Tool { path: Some(env!("CARGO_BIN_EXE_veriport").into()), ..Tool::default() },
        git: Tool { path: Some("git.exe".into()), ..Tool::default() },
        plugin: Some(plugin),
        ..Default::default()
    };
    let request = "用 Rust 重写 \"fastx\"\n第二行：100% & %PATH% ^ | < > !x! C:\\with space\\";
    let config = Config { request: request.into(), gateway: String::new(), summary_model: launch::NO_SUMMARY.into(), ..Default::default() };
    let run = launch::start(&dir.join("work"), &config, &detection).unwrap();
    until(&run, || run.state() != State::Running);
    assert_eq!(run.state(), State::Finished, "{:?}", fs::read_to_string(&run.errors));
    let log = fs::read_to_string(&run.log).unwrap();
    let event: serde_json::Value = serde_json::from_str(log.trim()).unwrap();
    assert!(event["guide"].as_str().unwrap().contains("Authoring host: Windows"));
    assert!(event["guide"].as_str().unwrap().contains("target/veriport-tmp"));
    assert_eq!((&event["args"][0], &event["args"][1]), (&"-p".into(), &format!("/skill:port {request}").into()), "{log}");
}
