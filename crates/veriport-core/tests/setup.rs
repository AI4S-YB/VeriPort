//! 环境配置：用本机的假下载源和假模型服务检查安装、换源、续传、校验和连接。不访问外网，不调用模型。
#![cfg(any(unix, windows))]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Once};

use veriport_core::launch::{self, Auth, Connection};
use veriport_core::setup::{self, Job, Kind, Source};

/// 整个测试进程用一个临时的配置目录，不碰真实的那个。
fn home() -> PathBuf {
    static ONCE: Once = Once::new();
    let dir = std::env::temp_dir().join(format!("veriport-setup-test-{}", std::process::id()));
    ONCE.call_once(|| {
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("VERIPORT_HOME", &dir);
        std::env::set_var("NO_PROXY", "127.0.0.1");
        std::env::remove_var("VERIPORT_GATEWAY_KEY");
        std::env::remove_var("VERIPORT_EVALUATOR_KEY");
    });
    dir
}

#[derive(Debug, Clone, Default)]
struct Request {
    line: String,
    headers: String,
}

type Log = Arc<Mutex<Vec<Request>>>;

/// 一个最小的 HTTP 服务：`answer` 给出状态码和正文，支持 Range。
fn serve(answer: impl Fn(&Request) -> (u16, Vec<u8>) + Send + Sync + 'static) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log: Log = Default::default();
    let (seen, answer) = (log.clone(), Arc::new(answer));
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (seen, answer) = (seen.clone(), answer.clone());
            std::thread::spawn(move || handle(stream, &seen, &*answer));
        }
    });
    (base, log)
}

fn handle(mut stream: TcpStream, seen: &Log, answer: &dyn Fn(&Request) -> (u16, Vec<u8>)) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request = Request::default();
    let _ = reader.read_line(&mut request.line);
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
        request.headers += &line;
    }
    let mut body = vec![0; length];
    let _ = reader.read_exact(&mut body);
    seen.lock().unwrap().push(request.clone());
    let (status, body) = answer(&request);
    let range = request.headers.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string));
    let head = match range.filter(|_| status == 200) {
        Some(range) => {
            let (from, to) = range.trim().split_once('-').unwrap();
            let from: usize = from.parse().unwrap();
            let to = to.parse().unwrap_or(usize::MAX).min(body.len() - 1);
            let head = format!("HTTP/1.1 206 X\r\nContent-Range: bytes {from}-{to}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len(), to + 1 - from);
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body[from..=to]);
            return;
        }
        None => format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()),
    };
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// 一个假的发布源：程序是 `program`，清单里的校验和是 `checksum`。
fn release_source(id: &'static str, program: Vec<u8>, checksum: String) -> (Source, Log) {
    let platform = setup::platform().unwrap();
    let size = program.len();
    let (base, log) = serve(move |request| match request.line.split(' ').nth(1).unwrap_or_default() {
        "/stable" => (200, b"9.9.9\n".to_vec()),
        "/9.9.9/manifest.json" => {
            (200, format!(r#"{{"platforms":{{"{platform}":{{"checksum":"{checksum}","size":{size}}}}}}}"#).into_bytes())
        }
        path if path.ends_with(if cfg!(windows) { "/claude.exe" } else { "/claude" }) => (200, program.clone()),
        _ => (404, Vec::new()),
    });
    (Source { id, kind: Kind::Official, base }, log)
}

#[test]
fn installing_skips_bad_sources_and_resumes_a_partial_download() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::En);
    let home = home();
    #[cfg(windows)]
    let mut program = {
        let src = home.join("fixture.rs");
        let exe = home.join("fixture.exe");
        fs::write(&src, r#"fn main() { println!("9.9.9 (Claude Code)"); }"#).unwrap();
        assert!(std::process::Command::new("rustc").arg(src).arg("-o").arg(&exe).status().unwrap().success());
        fs::read(exe).unwrap()
    };
    #[cfg(unix)]
    let mut program = b"#!/bin/sh\necho '9.9.9 (Claude Code)'\nexit 0\n".to_vec();
    program.resize(program.len().max(400_000), b'#');
    let good_sum = sha256(&program);
    let dead = Source { id: "dead", kind: Kind::Official, base: "http://127.0.0.1:1".into() };
    // 内容被换过的源：校验和对不上。
    let (tampered, _) = release_source("tampered", program.clone(), "0".repeat(64));
    let (good, log) = release_source("good", program.clone(), good_sum.clone());

    let job = Job::default();
    job.run(|job| setup::install_claude(&[dead.clone(), tampered.clone()], None, job));
    let state = job.snapshot();
    assert!(state.outcome.unwrap().is_err(), "{:?}", state.lines);
    assert!(!setup::managed_claude().exists(), "没有通过校验的程序不应该被装上");
    assert!(state.lines.iter().any(|line| line.contains("checksum does not match")), "{:?}", state.lines);

    // 上次下载了一半：接着下载，不从头来。
    let downloads = home.join("tools/downloads");
    fs::write(downloads.join(format!("claude-9.9.9-{}.part", &good_sum[..16])), &program[..150_000]).unwrap();
    let job = Job::default();
    job.run(|job| setup::install_claude(&[dead, tampered, good.clone()], None, job));
    let state = job.snapshot();
    assert_eq!(state.outcome, Some(Ok(())), "{:?}", state.lines);
    assert!(log.lock().unwrap().iter().any(|request| request.headers.to_ascii_lowercase().contains("range: bytes=150000-")));
    let installed = setup::managed_claude();
    assert_eq!(fs::read(&installed).unwrap(), program);
    #[cfg(unix)]
    assert_ne!(fs::metadata(&installed).unwrap().permissions().mode() & 0o111, 0);
    assert_eq!(fs::read_dir(&downloads).unwrap().count(), 0, "装好之后不留下载文件");

    // 取消：不再继续，原来装好的那一份还在。
    let job = Job::default();
    job.cancel();
    job.run(|job| setup::install_claude(&[good], None, job));
    assert_eq!(job.snapshot().outcome, Some(Err("cancelled".into())));
    assert!(installed.exists());
}

#[test]
fn a_saved_key_is_private_and_goes_only_to_its_own_address() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::En);
    let home = home();
    // 只认 x-api-key 的服务，没有模型列表时返回 404。
    let (base, log) = serve(|request| {
        let accepted = request.headers.to_ascii_lowercase().contains("x-api-key: sk-test-1");
        match (accepted, request.line.contains("/v1/messages")) {
            (false, _) => (401, br#"{"error":{"message":"bad key"}}"#.to_vec()),
            (true, true) => (200, br#"{"type":"message","content":[{"type":"text","text":"ok"}]}"#.to_vec()),
            (true, false) => (404, Vec::new()),
        }
    });
    let (listing, other) = serve(|_| (200, br#"{"data":[{"id":"m-1"},{"id":"m-2"}]}"#.to_vec()));

    let connection = Connection { base_url: base.clone(), api_key: "sk-test-1".into(), model: "m".into(), ..Default::default() };
    launch::save_connection(&connection).unwrap();
    #[cfg(unix)]
    let mode = fs::metadata(home.join("connection.json")).unwrap().permissions().mode() & 0o777;
    #[cfg(unix)]
    assert_eq!(mode, 0o600);
    assert!(!format!("{connection:?}").contains("sk-test-1"), "密钥不应出现在调试输出里");

    // 自动换成服务方接受的认证方式；没有列表也算连上，提示自己填模型名。
    let gateway = launch::probe_gateway(&base, &[]);
    assert!(gateway.reachable && gateway.models.is_empty(), "{gateway:?}");
    assert_eq!(gateway.auth, Auth::ApiKey);
    assert_eq!(launch::test_model(&base, "m").unwrap(), Auth::ApiKey);
    assert_eq!(log.lock().unwrap().iter().filter(|request| request.line.starts_with("POST")).count(), 2);

    // 换一个地址：不带上一个地址的密钥。
    let gateway = launch::probe_gateway(&listing, &[]);
    assert_eq!(gateway.models.len(), 2);
    assert!(!other.lock().unwrap().iter().any(|request| request.headers.contains("sk-test-1")));

    // 密钥不对：说清楚，不算连上。
    launch::save_connection(&Connection { api_key: "wrong".into(), ..connection }).unwrap();
    let gateway = launch::probe_gateway(&base, &[]);
    assert!(!gateway.reachable && gateway.problem.contains("bad key"), "{gateway:?}");
    // 没有启动过的工作目录带出存下的模型来源。
    let config = launch::load_config(&home.join("nowhere"));
    assert_eq!((config.gateway.as_str(), config.model.as_str()), (base.as_str(), "m"));
}

#[test]
fn base_urls_are_tidied_and_checked() {
    let tidy = |text: &str| launch::normalize_base_url(text).ok();
    assert_eq!(tidy(" https://api.example.com/anthropic/ ").as_deref(), Some("https://api.example.com/anthropic"));
    assert_eq!(tidy("https://api.example.com/v1/messages").as_deref(), Some("https://api.example.com"));
    assert_eq!(tidy("http://127.0.0.1:3425/v1").as_deref(), Some("http://127.0.0.1:3425"));
    for bad in ["", "api.example.com", "https://", "ftp://x", "https://a b", "https://a\"b"] {
        assert_eq!(tidy(bad), None, "{bad}");
    }
    assert!(launch::sends_key_in_clear("http://10.0.0.8:8000"));
    assert!(launch::sends_key_in_clear("http://localhost.example.com"));
    for safe in ["https://x.com", "http://127.0.0.1:3425", "http://localhost:1/x", "http://[::1]:80"] {
        assert!(!launch::sends_key_in_clear(safe), "{safe}");
    }
}

#[test]
fn the_local_evaluator_is_set_up_once_and_never_overwritten() {
    let home = home();
    assert_eq!(setup::evaluator_ready(), None);
    let place = home.join("evaluator place");
    setup::setup_local_evaluator(&place).unwrap();
    assert_eq!(setup::evaluator_ready(), Some(place.join("{project}").display().to_string()));
    let (key, config) = (fs::read(home.join("evaluator.key")).unwrap(), fs::read(home.join("evaluator.yaml")).unwrap());
    setup::setup_local_evaluator(&home.join("another")).unwrap();
    assert_eq!(fs::read(home.join("evaluator.key")).unwrap(), key);
    assert_eq!(fs::read(home.join("evaluator.yaml")).unwrap(), config);
}

/// 真的从网上安装，手工运行（约 160 MB 和 300 MB）：
/// `VERIPORT_REAL=<空目录> cargo test -p veriport-core --test setup real_ -- --ignored --nocapture`
/// 全部装在那个目录里，不动本机已有的 Claude Code 和 Rust。
fn real(name: &str) -> PathBuf {
    home();
    let dir = PathBuf::from(std::env::var_os("VERIPORT_REAL").expect("VERIPORT_REAL")).join(name);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn finish(job: &Job, started: std::time::Instant) {
    let state = job.snapshot();
    println!("{}\n{:.0} s", state.lines.join("\n"), started.elapsed().as_secs_f64());
    assert_eq!(state.outcome, Some(Ok(())));
}

#[test]
#[ignore = "downloads Claude Code"]
fn real_claude_install() {
    let dir = real("claude");
    std::env::set_var("VERIPORT_HOME", &dir);
    let (job, started) = (Job::default(), std::time::Instant::now());
    job.run(|job| setup::install_claude(&setup::claude_sources(), None, job));
    finish(&job, started);
}

#[test]
#[ignore = "downloads the Rust toolchain"]
fn real_rust_install() {
    let dir = real("rust");
    std::env::set_var("CARGO_HOME", dir.join("cargo"));
    std::env::set_var("RUSTUP_HOME", dir.join("rustup"));
    std::env::set_var("RUSTUP_INIT_SKIP_PATH_CHECK", "yes");
    let (job, started) = (Job::default(), std::time::Instant::now());
    job.run(|job| setup::install_rust(&setup::rust_sources(), job));
    finish(&job, started);
}
