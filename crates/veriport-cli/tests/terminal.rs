//! 带界面的运行：真的用 `veriport tty-host` 托管一个假的 `claude`，检查按键、窗口大小、停止和时间上限。
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use veriport_core::launch::{self, Config, Detection, Gateway, Run, State, Tool};
use veriport_core::tty::{Link, Message};

fn start(name: &str, body: &str, max_hours: f64) -> (PathBuf, Run) {
    let dir = std::env::temp_dir().join(format!("veriport-terminal-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let claude = dir.join("claude");
    fs::write(&claude, format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}/args.txt\"\n{body}\n", dir.display())).unwrap();
    fs::set_permissions(&claude, fs::Permissions::from_mode(0o755)).unwrap();
    let detection = Detection {
        claude: Tool { path: Some(claude), version: "fake".into() },
        veriport: Tool { path: Some(env!("CARGO_BIN_EXE_veriport").into()), version: "test".into() },
        git: Tool { path: Some("/usr/bin/git".into()), version: "fake".into() },
        plugin: Some(dir.clone()),
        gateway: Gateway { url: "http://127.0.0.1:1".into(), reachable: true, ..Default::default() },
        ..Default::default()
    };
    let config = Config { request: "rewrite x".into(), model: "m".into(), gateway: "http://127.0.0.1:1".into(), terminal: true, max_hours, agent: "claude".into(), summary_model: launch::NO_SUMMARY.into(), ..Default::default() };
    let run = launch::start(&dir.join("work"), &config, &detection).unwrap();
    (dir, run)
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "没有等到：{what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn screen(run: &Run) -> String {
    String::from_utf8_lossy(&fs::read(&run.session.as_ref().unwrap().screen).unwrap_or_default()).into_owned()
}

fn link(run: &Run) -> Link {
    let keys: &Path = &run.session.as_ref().unwrap().keys;
    let mut link = None;
    until("按键的管道", || {
        link = Link::open(keys);
        link.is_some()
    });
    link.unwrap()
}

#[test]
fn keys_and_size_reach_the_program_and_its_exit_code_is_kept() {
    let (dir, run) = start("keys", "test -t 0 && test -t 1 && echo is-a-terminal\nread line\necho \"got <$line>\"\nstty size\nexit 3", 0.0);
    until("程序启动", || screen(&run).contains("is-a-terminal"));
    let session = run.session.clone().unwrap();
    let args = fs::read_to_string(dir.join("args.txt")).unwrap();
    assert!(args.starts_with("/veriport:port rewrite x\n") && args.contains(&format!("--session-id\n{}", session.id)), "{args}");
    assert!(!args.lines().any(|arg| arg == "-p"), "带界面的运行不能用 -p：{args}");
    assert_eq!(run.state(), State::Running);

    // 新的一个连接也能用：界面关掉再打开就是这样。
    link(&run).send(Message::Size { cols: 91, rows: 27 });
    let link = link(&run);
    std::thread::sleep(Duration::from_millis(400));
    link.send(Message::Keys("中文 ok\r".into()));
    until("结束", || run.state() != State::Running);
    assert_eq!(run.state(), State::Failed(3));
    let screen = screen(&run);
    assert!(screen.contains("got <中文 ok>") && screen.contains("27 91"), "{screen}");
    assert!(!session.keys.exists());
    assert!(Link::open(&session.keys).is_none());
}

#[test]
fn stop_and_the_time_limit_end_the_program_itself() {
    let body = "echo $$ > \"$(dirname \"$0\")/pid\"\necho up\nwhile :; do sleep 1; done";
    for (name, hours) in [("stop", 0.0), ("limit", 1.0 / 3600.0)] {
        let (dir, run) = start(name, body, hours);
        until("程序启动", || screen(&run).contains("up"));
        let pid = fs::read_to_string(dir.join("pid")).unwrap().trim().to_string();
        if name == "stop" {
            run.stop().unwrap();
        }
        until("停止", || run.state() == State::Failed(143));
        until("里面的程序也结束", || !std::process::Command::new("kill").args(["-0", &pid]).stderr(std::process::Stdio::null()).status().unwrap().success());
    }
}

#[test]
fn a_huge_screen_record_is_replaced_and_the_modes_are_kept() {
    use std::os::unix::fs::MetadataExt;
    let body = "printf '\\033[?1049h\\033[?2004h'\nread go\nyes 0123456789012345678901234567890123456789 | head -c 27000000\necho the-end";
    let (_dir, run) = start("huge", body, 0.0);
    let path = run.session.as_ref().unwrap().screen.clone();
    until("程序启动", || screen(&run).contains("\x1b[?2004h"));
    let before = fs::metadata(&path).unwrap().ino();
    link(&run).send(Message::Keys("\r".into()));
    until("结束", || run.state() != State::Running);
    assert_eq!(run.state(), State::Finished);
    let after = fs::metadata(&path).unwrap();
    assert_ne!(before, after.ino(), "应当换成新文件");
    assert!(after.len() < 24 * 1024 * 1024, "{}", after.len());
    let text = screen(&run);
    assert!(text.starts_with("\x1b[?1049h\x1b[?2004h") && text.trim_end().ends_with("the-end"));
}
