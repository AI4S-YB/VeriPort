//! `veriport narrate`：用一个假的模型接口走完一次运行的进度汇报。不调用任何真实的模型。
#![cfg(unix)]

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use veriport_core::launch::{Config, Run, NO_SUMMARY};

const KEY: &str = "sk-narrate-test";

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-narrate-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// 依次给出准备好的回答，把收到的请求（头部和正文）交回来。
fn fake_model(answers: Vec<(u32, Value)>) -> (String, Receiver<(String, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (send, receive) = channel();
    std::thread::spawn(move || {
        for (status, answer) in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let (mut bytes, mut chunk) = (Vec::new(), [0; 4096]);
            let (head, body) = loop {
                let count = stream.read(&mut chunk).unwrap();
                bytes.extend_from_slice(&chunk[..count]);
                let Some(end) = bytes.windows(4).position(|four| four == b"\r\n\r\n") else { continue };
                let head = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                let length: usize = head.lines().find_map(|line| line.strip_prefix("content-length: ")).unwrap().trim().parse().unwrap();
                if bytes.len() >= end + 4 + length {
                    break (head, serde_json::from_slice(&bytes[end + 4..]).unwrap());
                }
            };
            let answer = answer.to_string();
            write!(stream, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).unwrap();
            let _ = send.send((head, body));
        }
    });
    (url, receive)
}

fn says(text: &str) -> (u32, Value) {
    (200, json!({"content": [{"type": "thinking", "thinking": "hm"}, {"type": "text", "text": text}], "usage": {"input_tokens": 100, "output_tokens": 10}}))
}

/// 一次“运行”：由 `pid` 这个进程代表它还活着。
fn a_run(dir: &Path, url: &str, pid: u32) -> Run {
    let file = |extension: &str| dir.join(format!("one.{extension}"));
    fs::write(file("jsonl"), json!({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "He said \"build\"\nC:\\tmp 画像完成"}]}}).to_string() + "\n").unwrap();
    let config = Config { request: "rewrite fastx_trimmer in Rust".into(), model: "big".into(), summary_model: "small".into(), gateway: url.into(), ..Default::default() };
    serde_json::from_value(json!({"id": "one", "config": config, "workdir": dir, "pid": pid, "created": 0, "started_at": "2026-12-26T10:00:00+09:00",
        "log": file("jsonl"), "errors": file("err"), "exit": file("exit"), "session": null})).unwrap()
}

fn narrate(dir: &Path, run: &Run) -> Child {
    let record = dir.join("one.run.json");
    fs::write(&record, serde_json::to_string(run).unwrap()).unwrap();
    let job = json!({"run": record, "model": run.config.narrator_model().unwrap(), "every_seconds": 1});
    Command::new(env!("CARGO_BIN_EXE_veriport"))
        .arg("narrate").env("VERIPORT_NARRATE_JOB", job.to_string()).env("VERIPORT_GATEWAY_KEY", KEY).env("VERIPORT_HOME", dir.join("home")).env("VERIPORT_LANG", "zh")
        .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(20), "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[test]
fn a_separate_model_reports_progress_survives_a_refusal_and_stops_with_the_run() {
    let dir = empty_dir("reports");
    let (url, requests) = fake_model(vec![says("画像已完成。"), (500, json!({"error": {"message": "busy"}})), says("契约已写好。\n\n等你批准。")]);
    let mut alive = Command::new("sleep").arg("60").spawn().unwrap();
    let run = a_run(&dir, &url, alive.id());
    let mut child = narrate(&dir, &run);

    let next = || requests.recv_timeout(Duration::from_secs(20)).unwrap();
    let (head, body) = next();
    assert!(head.starts_with("post /v1/messages") && head.contains(KEY), "{head}");
    assert_eq!(body["model"], "small");
    // 没有工具：它只能说话。
    assert!(body.get("tools").is_none());
    let told = body["messages"][0]["content"].as_str().unwrap();
    // 引号、反斜杠和中文原样送到。
    assert!(told.contains("supervisor said: He said \"build\" C:\\tmp 画像完成"), "{told}");
    assert!(told.contains("rewrite fastx_trimmer in Rust") && told.contains("this is the first"), "{told}");
    wait_for("the first report", || run.brief().is_some_and(|brief| brief.reports.len() == 1));

    // 没有新的活动就不再问；有了才问，带上前一次的汇报，不重复旧的活动。
    assert!(requests.recv_timeout(Duration::from_millis(2500)).is_err());
    let line = json!({"type": "tool_execution_end", "toolCallId": "c1", "toolName": "bash", "isError": true, "result": {"content": [{"type": "text", "text": "no such directory"}]}}).to_string()
        + "\n" + &json!({"type": "message_end", "message": {"role": "assistant", "content": [{"type": "text", "text": "contract drafted"}]}}).to_string() + "\n";
    fs::OpenOptions::new().append(true).open(&run.log).unwrap().write_all(line.as_bytes()).unwrap();
    next();
    wait_for("the refusal", || run.brief().is_some_and(|brief| brief.problem.contains("busy") && brief.reports.len() == 1));

    // 运行结束：没送成的活动再送一次，然后退出。
    fs::write(&run.exit, "0\n").unwrap();
    let (_, body) = next();
    let told = body["messages"][0]["content"].as_str().unwrap();
    assert!(told.contains("contract drafted") && told.contains("画像已完成。") && !told.contains("He said"), "{told}");
    // 一条普通命令的报错不送：它会被当成“卡住了”。运行已经结束要说清楚。
    assert!(!told.contains("no such directory") && told.contains("HAS ENDED"), "{told}");
    assert!(child.wait().unwrap().success());
    let brief = run.brief().unwrap();
    assert_eq!(brief.reports[1].text, "契约已写好。 等你批准。");
    assert_eq!((brief.problem.as_str(), brief.input_tokens, brief.output_tokens), ("", 200, 20));
    // 密钥不落到运行目录里。
    for entry in fs::read_dir(&dir).unwrap().flatten().filter(|entry| entry.path().is_file()) {
        assert!(!fs::read_to_string(entry.path()).unwrap().contains(KEY), "{:?}", entry.path());
    }
    let _ = alive.kill();
    let _ = alive.wait();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn reports_follow_the_main_model_unless_chosen_or_turned_off() {
    let mut config = Config { model: "big".into(), ..Default::default() };
    assert_eq!(config.narrator_model(), Some("big"));
    config.pick(Some("narrator"), "small".into());
    assert_eq!((config.narrator_model(), config.model_of("implementer")), (Some("small"), "big"));
    config.pick(Some("narrator"), NO_SUMMARY.into());
    assert_eq!(config.narrator_model(), None);
    // Agent 自己的登录没有可以直接调用的接口。
    assert_eq!(Config { gateway: String::new(), summary_model: String::new(), ..config }.narrator_model(), None);
}
