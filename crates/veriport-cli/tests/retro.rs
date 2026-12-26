//! 一轮没有达标之后：自动写总结，再带着交接启动下一轮。模型接口和 pi 都是假的。
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use veriport_core::launch::{self, Config, Run, NO_SUMMARY, RUNS_DIR};
use veriport_core::retro::{self, Direction, Retro};

const KEY: &str = "sk-retro-test";
const VERIPORT: &str = env!("CARGO_BIN_EXE_veriport");
const FIRST: &str = "20260102-010000000000-big";

struct Desk(PathBuf);

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Desk {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("veriport-retro-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("work").join(RUNS_DIR)).unwrap();
        Self(dir.canonicalize().unwrap())
    }

    fn work(&self) -> PathBuf {
        self.0.join("work")
    }

    fn veriport(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(VERIPORT);
        command.arg("-C").arg(self.work()).args(arguments);
        command.env("HOME", &self.0).env("VERIPORT_HOME", self.0.join("home")).env("VERIPORT_GATEWAY_KEY", KEY).env("VERIPORT_LANG", "zh").env_remove("VERIPORT_RUN_ID");
        command
    }

    /// 一次在 01:00 启动、一小时上限、03:00 被停下的运行。
    fn stopped_run(&self, id: &str, config: Config) -> Run {
        let file = |kind: &str| self.work().join(RUNS_DIR).join(format!("{id}.{kind}"));
        let line = json!({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "still on the debug output"}]}});
        fs::write(file("jsonl"), format!("{line}\n")).unwrap();
        fs::write(file("inbox"), json!({"at": 1, "text": "请先做 M2"}).to_string() + "\n").unwrap();
        fs::write(file("exit"), "143\n").unwrap();
        let ended = std::time::UNIX_EPOCH + Duration::from_secs(1_767_322_800); // 2026-01-02T03:00:00Z
        for kind in ["jsonl", "exit"] {
            fs::File::options().write(true).open(file(kind)).unwrap().set_modified(ended).unwrap();
        }
        let run: Run = serde_json::from_value(json!({"id": id, "config": Config { max_hours: 1.0, ..config }, "workdir": self.work(), "pid": 1, "created": 0,
            "started_at": "2026-01-02T01:00:00+00:00", "log": file("jsonl"), "errors": file("err"), "exit": file("exit"), "session": null})).unwrap();
        fs::write(file("run.json"), serde_json::to_string(&run).unwrap()).unwrap();
        run
    }

    /// 上面那次运行做的项目：契约还没有批准。
    fn project(&self) -> PathBuf {
        let root = self.work().join("bioawk-rs");
        let made = Command::new(VERIPORT).args(["-C", root.to_str().unwrap(), "init", "--request", "rewrite bioawk"]).env("VERIPORT_HOME", self.0.join("home")).env("HOME", &self.0).env("VERIPORT_RUN_ID", FIRST).output().unwrap();
        assert!(made.status.success(), "{made:?}");
        fs::write(root.join("veriport/ledger.md"), "# Ledger\n\nM1 stuck on pointer addresses\n").unwrap();
        root
    }
}

/// 依次给出准备好的回答，把收到的请求正文交回来。
fn fake_model(answers: Vec<(u32, Value)>) -> (String, Receiver<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = channel();
    std::thread::spawn(move || {
        for (status, answer) in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let (mut bytes, mut chunk) = (Vec::new(), [0; 4096]);
            let body: Value = loop {
                let count = stream.read(&mut chunk).unwrap();
                bytes.extend_from_slice(&chunk[..count]);
                let Some(end) = bytes.windows(4).position(|four| four == b"\r\n\r\n") else { continue };
                let head = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                let length: usize = head.lines().find_map(|line| line.strip_prefix("content-length: ")).map_or(0, |length| length.trim().parse().unwrap());
                if bytes.len() >= end + 4 + length {
                    break serde_json::from_slice(&bytes[end + 4..]).unwrap_or_default();
                }
            };
            let answer = answer.to_string();
            write!(stream, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).unwrap();
            let _ = send.send(body);
        }
    });
    (url, receive)
}

fn says(text: &str) -> (u32, Value) {
    (200, json!({"content": [{"type": "text", "text": text}], "usage": {"input_tokens": 100, "output_tokens": 10}}))
}

fn a_review(prompt: &str) -> (u32, Value) {
    says(&json!({"summary": "停在第一个里程碑。", "lessons": ["先做真正会用到的功能。"], "direction": "narrow", "why": "两小时没有通过一个里程碑。", "prompt": prompt, "later": ["SAM 和 VCF"], "notes": ["src/lex.rs works"]}).to_string())
}

fn config(url: &str) -> Config {
    Config { request: "用 Rust 重写 bioawk".into(), model: "big".into(), summary_model: "small".into(), gateway: url.into(), ..Default::default() }
}

fn printed(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr)
}

#[test]
fn a_round_that_hit_its_limit_is_reviewed_by_the_supervisors_model() {
    let desk = Desk::new("auto");
    // 第一次回答不成样子：再问一次。
    let (url, requests) = fake_model(vec![says("运行已结束。"), says("I cannot do that"), a_review("用 Rust 重写 bioawk，先只做 -c fastx")]);
    let run = desk.stopped_run(FIRST, config(&url));
    desk.project();
    let record = run.log.with_extension("run.json");
    let job = json!({"run": record, "model": "small", "every_seconds": 1});
    assert!(desk.veriport(&["narrate"]).env("VERIPORT_NARRATE_JOB", job.to_string()).status().unwrap().success());

    let asked: Vec<Value> = requests.try_iter().collect();
    assert_eq!(asked.iter().map(|body| body["model"].as_str().unwrap()).collect::<Vec<_>>(), ["small", "big", "big"]);
    let told = asked[2]["messages"][0]["content"].as_str().unwrap();
    for part in ["到了时间上限", "time limit: 1 h", "M1 stuck on pointer addresses", "still on the debug output", "请先做 M2", "运行已结束。"] {
        assert!(told.contains(part), "{part} is missing from {told}");
    }
    let retro = Retro::of(&run).unwrap();
    assert!(retro.ready() && retro.problem.is_empty());
    assert_eq!((retro.direction, retro.prompt.as_str(), retro.model.as_str()), (Direction::Narrow, "用 Rust 重写 bioawk，先只做 -c fastx", "big"));
    assert!(!retro::writing(&run));

    // 已经有了就只显示，不再花一次调用；密钥不落到运行目录里。
    let shown = desk.veriport(&["runs", "review", FIRST]).output().unwrap();
    assert!(shown.status.success() && printed(&shown).contains("先只做 -c fastx") && printed(&shown).contains(&format!("--after {FIRST}")), "{}", printed(&shown));
    for entry in fs::read_dir(desk.work().join(RUNS_DIR)).unwrap().flatten().filter(|entry| entry.path().is_file()) {
        assert!(!fs::read_to_string(entry.path()).unwrap().contains(KEY), "{:?}", entry.path());
    }
}

#[test]
fn a_failed_review_says_why_and_keeps_the_one_before() {
    let desk = Desk::new("failed");
    let (url, _requests) = fake_model(vec![a_review("先做一块"), (500, json!({"error": {"message": "busy"}}))]);
    let run = desk.stopped_run(FIRST, config(&url));
    assert_eq!(retro::problem(&run), "");
    assert!(desk.veriport(&["runs", "review", FIRST]).output().unwrap().status.success());
    let again = desk.veriport(&["runs", "review", FIRST, "--again"]).output().unwrap();
    assert!(!again.status.success() && printed(&again).contains("busy"));
    let retro = Retro::of(&run).unwrap();
    assert!(retro.ready() && retro.prompt == "先做一块" && retro.problem.contains("busy"), "{retro:?}");
    // 用 Agent 自己的登录时没有可以直接调用的接口。
    assert_ne!(retro::problem(&desk.stopped_run("own", Config { gateway: String::new(), ..config("") })), "");
}

/// 假的 pi：记下交给它的任务，立刻做完。
fn fake_pi(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).unwrap();
    let script = r##"#!/bin/sh
[ "$1" = --version ] && echo 1.4.0 && exit
while IFS= read -r line; do
  case "$line" in
    *'"type":"get_state"'*) echo '{"type":"response","id":"veriport-state","command":"get_state","success":true,"data":{"sessionId":"01a2b076-24af-7627-ad7c-312fcdd4a4a3"}}' ;;
    *'"type":"prompt"'*)
      printf '%s\n' "$line" > "DIR/prompt.txt"
      echo '{"type":"response","id":"veriport-prompt","command":"prompt","success":true}'
      echo '{"type":"agent_settled","aborted":false}' ;;
  esac
done
"##
    .replace("DIR", &dir.display().to_string());
    fs::write(bin.join("pi"), script).unwrap();
    fs::set_permissions(bin.join("pi"), fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn the_next_round_starts_from_the_suggested_request_with_a_handoff() {
    let desk = Desk::new("next");
    let models = || (200, json!({"data": [{"id": "big"}]}));
    let (url, _requests) = fake_model(vec![a_review("用 Rust 重写 bioawk，先只做 -c fastx"), models(), models(), models()]);
    let first = desk.stopped_run(FIRST, config(&url));
    let project = desk.project();
    let bin = fake_pi(&desk.0);
    let launch = |extra: &[&str]| {
        let path = std::env::join_paths(std::iter::once(bin.clone()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap()))).unwrap();
        let mut arguments = vec!["launch", "--after", FIRST, "--model", "big", "--gateway", &url, "--summary-model", NO_SUMMARY];
        arguments.extend(extra);
        desk.veriport(&arguments).env("PATH", path).env("VERIPORT_PLUGIN_DIR", concat!(env!("CARGO_MANIFEST_DIR"), "/../..")).output().unwrap()
    };

    // 还没有总结，又没有写任务：不猜。
    let early = launch(&[]);
    assert!(!early.status.success() && printed(&early).contains("还没有总结"), "{}", printed(&early));
    assert!(desk.veriport(&["runs", "review", FIRST]).output().unwrap().status.success());

    let started = launch(&[]);
    assert!(started.status.success() && printed(&started).contains("第 2 轮"), "{}", printed(&started));
    let runs = launch::list(&desk.work());
    let second = runs.iter().find(|run| run.id != FIRST).unwrap();
    assert_eq!((second.config.after.as_str(), second.config.request.as_str()), (FIRST, "用 Rust 重写 bioawk，先只做 -c fastx"));
    assert_eq!((retro::round(&runs, &first), retro::round(&runs, second)), (1, 2));
    // 下一个任务不会跟着接到这一轮后面。
    assert_eq!(launch::load_config(&desk.work()).after, "");

    let started = Instant::now();
    while !(second.exit.exists() && desk.0.join("prompt.txt").exists()) {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(30));
    }
    let handoff = second.log.with_extension("handoff.md");
    let sent: Value = serde_json::from_str(&fs::read_to_string(desk.0.join("prompt.txt")).unwrap()).unwrap();
    let sent = sent["message"].as_str().unwrap();
    assert!(sent.starts_with("/skill:port 用 Rust 重写 bioawk，先只做 -c fastx [Note from VeriPort") && sent.contains(handoff.to_str().unwrap()) && !sent.contains('\n'), "{sent}");
    let text = fs::read_to_string(&handoff).unwrap();
    for part in ["# Handoff from round 1", project.canonicalize().unwrap().to_str().unwrap(), "not approved yet", "停在第一个里程碑。", "src/lex.rs works", "SAM 和 VCF"] {
        assert!(text.contains(part), "{part} is missing from {text}");
    }
    // 第三轮看得到前两轮；上一轮不存在或还在运行时不启动。
    let third = Run { id: "third".into(), config: Config { after: second.id.clone(), ..second.config.clone() }, ..second.clone() };
    assert_eq!(retro::earlier(&runs, &third).iter().map(|run| run.id.as_str()).collect::<Vec<_>>(), [FIRST, second.id.as_str()]);
    assert!(retro::handoff(second).contains("## Rounds before that") && retro::handoff(second).contains("用 Rust 重写 bioawk"));
    fs::remove_file(&first.exit).unwrap();
    let busy = Run { pid: std::process::id(), ..first.clone() };
    fs::write(first.log.with_extension("run.json"), serde_json::to_string(&busy).unwrap()).unwrap();
    let refused = launch(&["--request", "x"]);
    assert!(!refused.status.success() && printed(&refused).contains("还在运行"), "{}", printed(&refused));
}
