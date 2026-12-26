//! `veriport web`：只有拿到链接的人能用这个网页，而且链接只能用一次。
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};

use serde_json::{json, Value};

const VERIPORT: &str = env!("CARGO_BIN_EXE_veriport");
const KEY: &str = "sk-test-only-0001";

struct Page {
    server: Child,
    _output: Lines<BufReader<ChildStdout>>,
    home: PathBuf,
    port: u16,
    code: String,
}

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}

impl Page {
    fn open(name: &str) -> Self {
        let home = std::env::temp_dir().join(format!("veriport-web-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(home.join("work")).unwrap();
        fs::create_dir_all(home.join(".config/veriport")).unwrap();
        // 没有服务在听的地址：测试不连任何真正的模型服务。
        fs::write(home.join(".config/veriport/connection.json"), json!({"base_url": "http://127.0.0.1:9", "api_key": KEY}).to_string()).unwrap();
        let mut server = Command::new(VERIPORT)
            .args(["-C", home.join("work").to_str().unwrap(), "web", "--no-open", "--port", "0"])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // 管道要一直开着：服务在链接之后还会打印，管道关了它就会退出。
        let mut output = BufReader::new(server.stdout.take().unwrap()).lines();
        let link = output.by_ref().map_while(Result::ok).find(|line| line.trim().starts_with("http://")).unwrap();
        let (address, code) = link.trim().split_once("/#").unwrap();
        let port = address.rsplit_once(':').unwrap().1.parse().unwrap();
        Self { server, _output: output, home, port, code: code.to_string() }
    }

    fn ask(&self, method: &str, path: &str, host: &str, token: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-VeriPort-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (head.split(' ').nth(1).unwrap().parse().unwrap(), body.to_string())
    }

    fn enter(&self) -> (u16, Value) {
        let (status, body) = self.ask("POST", "/api/enter", "localhost", "", &json!({"code": self.code}).to_string());
        (status, serde_json::from_str(&body).unwrap())
    }
}

#[test]
fn a_link_works_once_and_nothing_works_without_it() {
    let page = Page::open("access");
    assert_eq!(page.ask("GET", "/", "127.0.0.1", "", "").0, 200);
    // 别的网站把自己的域名指到本机，也进不来。
    assert_eq!(page.ask("GET", "/", "example.com", "", "").0, 403);
    assert_eq!(page.ask("GET", "/api/state", "127.0.0.1", "", "").0, 403);
    assert_eq!(page.ask("POST", "/api/start", "127.0.0.1", &page.code, "{}").0, 403);

    let (status, answer) = page.enter();
    assert_eq!(status, 200);
    let token = answer["token"].as_str().unwrap();
    assert_eq!(page.enter().0, 403);

    let (status, state) = page.ask("GET", "/api/state", "localhost:1", token, "");
    assert_eq!(status, 200);
    assert!(!state.contains(KEY));
    let state: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["connection"]["hasKey"], true);
    assert_eq!(page.ask("GET", "/api/state", "example.com", token, "").0, 403);
}

#[test]
fn the_saved_key_is_not_carried_over_to_another_address() {
    let page = Page::open("key");
    let token = page.enter().1["token"].as_str().unwrap().to_string();
    let connect = |url: &str| {
        let (status, body) = page.ask("POST", "/api/connect", "localhost", &token, &json!({"url": url}).to_string());
        assert_eq!(status, 200, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()["state"]["connection"]["hasKey"].as_bool().unwrap()
    };
    assert!(connect("http://127.0.0.1:9"));
    assert!(!connect("http://127.0.0.1:10"));
    assert!(!fs::read_to_string(page.home.join(".config/veriport/connection.json")).unwrap().contains(KEY));
}

#[test]
fn a_decision_goes_only_to_the_project_on_the_page() {
    let page = Page::open("decide");
    let token = page.enter().1["token"].as_str().unwrap().to_string();
    let body = json!({"dir": "/somewhere/else", "id": "W", "decision": "proceed", "by": "Xu", "note": ""}).to_string();
    let (status, said) = page.ask("POST", "/api/decide", "localhost", &token, &body);
    assert_eq!(status, 400);
    assert!(said.contains("another project"), "{said}");
}

#[test]
fn the_page_lists_the_history_and_rolls_back_only_the_project_it_shows() {
    let page = Page::open("history");
    let work = page.home.join("work");
    let run = |args: &[&str]| assert!(Command::new(VERIPORT).arg("-C").arg(work.join("port")).args(args).env("HOME", &page.home).stdout(Stdio::null()).status().unwrap().success(), "{args:?}");
    run(&["init", "--request", "rewrite tool"]);
    fs::create_dir_all(work.join("port/src")).unwrap();
    fs::write(work.join("port/src/main.rs"), "fn main() {}\n").unwrap();
    run(&["relock", "--by", "tester"]);
    fs::write(work.join("port/src/main.rs"), "fn main() { wrong }\n").unwrap();

    let token = page.enter().1["token"].as_str().unwrap().to_string();
    let get = |path: &str| {
        let (status, body) = page.ask("GET", path, "localhost", &token, "");
        assert_eq!(status, 200, "{path}: {body}");
        serde_json::from_str::<Value>(&body).unwrap()
    };
    assert_eq!(page.ask("GET", "/api/history", "localhost", "", "").0, 403);
    // 页面隔一会儿才发现新建的项目。
    let dir = (0..60).find_map(|_| {
        let dir = get("/api/state")["dir"].as_str().unwrap().to_string();
        if dir.ends_with("port") {
            return Some(dir);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        None
    }).expect("项目没有出现");
    let past = get("/api/history");
    let rows = past["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{past}");
    assert_eq!(past["edited"], true);
    assert_eq!(rows[0]["files"]["rows"][0]["path"], "src/main.rs");
    let id = rows[0]["id"].as_str().unwrap();
    assert_eq!(get(&format!("/api/rollback?dir={dir}&id={id}"))["count"], 1);

    let back = |dir: &str| page.ask("POST", "/api/rollback", "localhost", &token, &json!({"dir": dir, "id": id}).to_string());
    let (status, said) = back("/somewhere/else");
    assert!(status == 400 && said.contains("another project"), "{said}");
    assert_eq!(fs::read_to_string(work.join("port/src/main.rs")).unwrap(), "fn main() { wrong }\n");
    let (status, said) = back(&dir);
    assert_eq!(status, 200, "{said}");
    assert_eq!(fs::read_to_string(work.join("port/src/main.rs")).unwrap(), "fn main() {}\n");
    assert_eq!(get("/api/history")["rows"].as_array().unwrap().len(), 4);
}

#[test]
fn model_settings_are_saved_and_wrong_ones_refused() {
    let page = Page::open("tune");
    let token = page.enter().1["token"].as_str().unwrap().to_string();
    let tune = |key: &str, value: &str| page.ask("POST", "/api/tune", "localhost", &token, &json!({"model": "kimi/k3", "key": key, "value": value}).to_string());
    let saved = || serde_json::from_str::<Value>(&fs::read_to_string(page.home.join(".config/veriport/connection.json")).unwrap()).unwrap()["tuning"].clone();
    assert_eq!(tune("thinking", "max").0, 200);
    assert_eq!(tune("context", "200000").0, 200);
    assert_eq!(saved(), json!({"kimi/k3": {"thinking": "max", "context": 200000, "output": 0}}));
    assert_ne!(tune("thinking", "huge").0, 200);
    assert_ne!(tune("speed", "1").0, 200);
    for key in ["thinking", "context"] {
        assert_eq!(tune(key, "").0, 200);
    }
    assert_eq!(saved(), json!({}));
}
