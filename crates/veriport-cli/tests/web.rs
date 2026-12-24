//! `veriport web`：只有拿到链接的人能用这个网页，而且链接只能用一次。
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use serde_json::{json, Value};

const VERIPORT: &str = env!("CARGO_BIN_EXE_veriport");
const KEY: &str = "sk-test-only-0001";

struct Page {
    server: Child,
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
        let link = BufReader::new(server.stdout.take().unwrap()).lines().map_while(Result::ok).find(|line| line.trim().starts_with("http://")).unwrap();
        let (address, code) = link.trim().split_once("/#").unwrap();
        let port = address.rsplit_once(':').unwrap().1.parse().unwrap();
        Self { server, home, port, code: code.to_string() }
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
