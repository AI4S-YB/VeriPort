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
            // 删除的东西移到这里，不进使用者的废纸篓。
            .env("VERIPORT_TRASH", home.join("trash"))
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
fn decision_review_opens_only_the_cited_files_for_the_shown_revision() {
    let page = Page::open("decision-review");
    let port = page.home.join("work/port");
    assert!(Command::new(VERIPORT).arg("-C").arg(&port).args(["init", "--request", "rewrite tool"])
        .env("HOME", &page.home).stdout(Stdio::null()).status().unwrap().success());
    fs::create_dir_all(port.join("references/upstream/parser")).unwrap();
    fs::create_dir_all(port.join("decisions/reference")).unwrap();
    fs::write(port.join("references/upstream/parser/Parser.py"), "def parse():\n    return None\n").unwrap();
    let path = port.join("decisions/reference/R0002.md");
    let record = "---\nid: R0002\ntitle: Missing value\nevidence: Parser.py:2\nimpact: No output\n---\n\nOriginal text\n";
    fs::write(&path, record).unwrap();
    let token = page.enter().1["token"].as_str().unwrap().to_owned();
    let get = |url: &str| page.ask("GET", url, "localhost", &token, "");
    let state = (0..60).find_map(|_| {
        let state: Value = serde_json::from_str(&get("/api/state").1).unwrap();
        if state["desk"]["items"][0]["id"] == "R0002" { return Some(state); }
        std::thread::sleep(std::time::Duration::from_millis(250));
        None
    }).expect("decision missing");
    let item = &state["desk"]["items"][0];
    assert_eq!(item["type"], "issue");
    assert_eq!(item["facts"][item["evidenceIndex"].as_u64().unwrap() as usize][1], "Parser.py:2");
    let url = format!("/api/decision-review?dir={}&id=R0002&revision={}", state["dir"].as_str().unwrap(), item["revision"].as_str().unwrap());
    let (status, body) = get(&url);
    assert_eq!(status, 200, "{body}");
    let review: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(review["text"], record);
    assert_eq!(review["path"], "decisions/reference/R0002.md");
    assert_eq!(review["snippets"][0]["lines"][1], json!({"number": 2, "text": "    return None", "cited": true}));
    assert_eq!(get(&url.replace("dir=", "dir=/elsewhere")).0, 400);
    assert_eq!(get(&url.replace("R0002", "R0003")).0, 400);
    fs::write(&path, record.replace("Parser.py:2", "Parser.py:1")).unwrap();
    assert_eq!(get(&url).0, 400);
    assert!(!port.join("decisions/rulings.json").exists());
}

#[test]
fn a_document_is_opened_and_changed_only_in_the_project_on_the_page() {
    let page = Page::open("documents");
    let port = page.home.join("work/port");
    assert!(Command::new(VERIPORT).arg("-C").arg(&port).args(["init", "--request", "rewrite tool"]).env("HOME", &page.home).stdout(Stdio::null()).status().unwrap().success());
    fs::write(port.join("specs/cli.md"), "# Options\n\n<b>one</b>\n").unwrap();
    let token = page.enter().1["token"].as_str().unwrap().to_string();
    let ask = |method: &str, path: &str, body: &str| {
        let (status, answer) = page.ask(method, path, "localhost", &token, body);
        (status, serde_json::from_str::<Value>(&answer).unwrap_or(Value::Null))
    };
    // 页面隔一会儿才发现新建的项目。
    let state = (0..60).find_map(|_| {
        let state = ask("GET", "/api/state", "").1;
        if state["dir"].as_str().is_some_and(|dir| dir.ends_with("port")) {
            return Some(state);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        None
    }).expect("项目没有出现");
    let dir = state["dir"].as_str().unwrap().to_string();
    assert!(state["docs"]["rows"].as_array().unwrap().iter().any(|row| row["rel"] == "specs/cli.md"), "{}", state["docs"]);
    assert_eq!(page.ask("GET", &format!("/api/document?dir={dir}&rel=specs/cli.md"), "localhost", "", "").0, 403);
    assert_eq!(ask("GET", "/api/document?dir=/somewhere/else&rel=specs/cli.md", "").0, 400);
    assert_eq!(ask("GET", &format!("/api/document?dir={dir}&rel=veriport/evaluator.yaml"), "").0, 400);
    let (status, open) = ask("GET", &format!("/api/document?dir={dir}&rel=specs/cli.md"), "");
    assert_eq!((status, open["blocks"][0]["kind"].as_str()), (200, Some("heading")));

    let save = |dir: &str, version: &str, text: &str| ask("POST", "/api/document", &json!({"dir": dir, "rel": "specs/cli.md", "version": version, "text": text, "changed": ["specs/cli.md"]}).to_string());
    let version = open["version"].as_str().unwrap();
    assert_eq!(save("/somewhere/else", version, "x").0, 400);
    let (status, saved) = save(&dir, version, "# Options\n\ntwo\n");
    assert_eq!((status, saved["said"]["saved"].as_str()), (200, Some("done")));
    assert!(saved["said"]["tell"].as_str().unwrap().contains("specs/cli.md"));
    assert_eq!(save(&dir, version, "three").1["said"]["saved"], "conflict");
    assert_eq!(fs::read_to_string(port.join("specs/cli.md")).unwrap(), "# Options\n\ntwo\n");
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

#[test]
fn a_task_is_deleted_only_from_the_directory_on_the_page_and_only_with_what_was_chosen() {
    let page = Page::open("delete");
    let work = page.home.join("work").canonicalize().unwrap();
    let runs = work.join(".veriport-runs");
    fs::create_dir_all(&runs).unwrap();
    let veriport = |args: &[&str], run: &str| {
        let output = Command::new(VERIPORT).arg("-C").arg(&work).args(args).env("HOME", &page.home).env("VERIPORT_TRASH", page.home.join("trash")).env("VERIPORT_LANG", "en").env("VERIPORT_RUN_ID", run).output().unwrap();
        (output.status.success(), String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr))
    };
    // 两次已经结束的运行，各建了一个项目；归属由命令自己记下的运行编号决定。
    for name in ["one", "two"] {
        let file = |kind: &str| runs.join(format!("{name}.{kind}"));
        fs::write(file("exit"), "0\n").unwrap();
        fs::write(file("jsonl"), "").unwrap();
        let run = json!({"id": name, "config": {"agent": "pi", "request": format!("port {name}")}, "workdir": work, "pid": 2147483646, "started_at": "2026-01-02T03:04:05+00:00", "log": file("jsonl"), "errors": file("err"), "exit": file("exit")});
        fs::write(file("run.json"), run.to_string()).unwrap();
        let made = Command::new(VERIPORT).arg("-C").arg(work.join(format!("port-{name}"))).args(["init", "--request", "x"]).env("HOME", &page.home).env("VERIPORT_RUN_ID", name).output().unwrap();
        assert!(made.status.success());
    }

    let token = page.enter().1["token"].as_str().unwrap().to_string();
    // 页面隔一会儿才重读目录。
    std::thread::sleep(std::time::Duration::from_millis(1000));
    let (status, left) = page.ask("GET", "/api/leftovers?run=one", "localhost", &token, "");
    assert_eq!(status, 200, "{left}");
    let left: Value = serde_json::from_str(&left).unwrap();
    assert_eq!(left["projects"].as_array().unwrap().len(), 1, "{left}");
    assert_eq!(left["projects"][0]["name"], "port-one");
    let delete = |dir: &str, projects: Value| page.ask("POST", "/api/delete", "localhost", &token, &json!({"dir": dir, "run": "one", "projects": projects}).to_string());
    assert_eq!(page.ask("GET", "/api/leftovers?run=one", "localhost", "", "").0, 403);
    assert!(delete("/somewhere/else", json!([])).1.contains("another directory"));
    assert_eq!(delete(work.to_str().unwrap(), json!([work.join("port-two")])).0, 400);
    assert!(work.join("port-two").exists() && runs.join("one.run.json").exists());

    let (status, said) = delete(work.to_str().unwrap(), json!([work.join("port-one")]));
    assert_eq!(status, 200, "{said}");
    assert!(!work.join("port-one").exists() && !runs.join("one.run.json").exists() && page.home.join("trash/port-one").is_dir());
    let state = &serde_json::from_str::<Value>(&said).unwrap()["state"];
    assert_eq!(state["runs"].as_array().unwrap().len(), 1);
    assert!(state["dir"].as_str().unwrap().ends_with("port-two"), "{}", state["dir"]);

    // 命令行走的是同一条路：先看，再删，没有点名的项目留着。
    let (ok, shown) = veriport(&["runs", "delete", "two", "--dry-run"], "");
    assert!(ok && shown.contains("port-two") && runs.join("two.run.json").exists(), "{shown}");
    let (ok, said) = veriport(&["runs", "delete", "two"], "");
    assert!(ok && said.contains("Kept the project"), "{said}");
    assert!(work.join("port-two").exists() && !runs.join("two.run.json").exists());
}

#[test]
fn two_tasks_at_once_each_have_their_own_results_and_only_the_one_in_use_is_protected() {
    let page = Page::open("owners");
    let work = page.home.join("work").canonicalize().unwrap();
    let runs = work.join(".veriport-runs");
    fs::create_dir_all(&runs).unwrap();
    let mut alive = Command::new("sleep").arg("60").spawn().unwrap();
    let record = |name: &str, pid: u32| {
        let file = |kind: &str| runs.join(format!("{name}.{kind}"));
        fs::write(file("jsonl"), "").unwrap();
        let run = json!({"id": name, "config": {"agent": "pi", "request": name}, "workdir": work, "pid": pid, "started_at": "2026-01-02T03:04:05+00:00", "log": file("jsonl"), "errors": file("err"), "exit": file("exit")});
        fs::write(file("run.json"), run.to_string()).unwrap();
    };
    let veriport = |project: &str, args: &[&str], run: &str| {
        let output = Command::new(VERIPORT).arg("-C").arg(work.join(project)).args(args).env("HOME", &page.home).env("VERIPORT_LANG", "en").env("VERIPORT_RUN_ID", run).output().unwrap();
        (output.status.success(), String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr))
    };
    fs::write(runs.join("done.exit"), "0\n").unwrap();
    record("done", 1);
    record("live", alive.id());
    // 正在运行的那个项目最后动过：以前两个任务都会指到它。
    for run in ["done", "live"] {
        let project = format!("port-{run}");
        assert!(veriport(&project, &["init", "--request", "x"], run).0);
        fs::create_dir_all(work.join(&project).join("src")).unwrap();
        fs::write(work.join(&project).join("src/main.rs"), "fn main() {}\n").unwrap();
        assert!(veriport(&project, &["relock", "--by", "tester"], run).0);
        fs::write(work.join(&project).join("src/main.rs"), "fn main() { wrong }\n").unwrap();
    }

    let token = page.enter().1["token"].as_str().unwrap().to_string();
    std::thread::sleep(std::time::Duration::from_millis(1000));
    for (run, live) in [("done", Value::Null), ("live", json!("live"))] {
        // 先取一次状态：页面要先看到这几次运行。
        assert_eq!(page.ask("GET", "/api/state", "localhost", &token, "").0, 200);
        let (status, said) = page.ask("POST", "/api/project", "localhost", &token, &json!({"run": run}).to_string());
        assert_eq!(status, 200, "{said}");
        let state = &serde_json::from_str::<Value>(&said).unwrap()["state"];
        assert!(state["dir"].as_str().unwrap().ends_with(&format!("port-{run}")), "{run}: {}", state["dir"]);
        assert_eq!(state["desk"]["liveRun"], live);
    }
    let (_, listed) = veriport("", &["runs"], "");
    assert!(listed.contains("port-done") && listed.contains("port-live"), "{listed}");

    let back = |project: &str| {
        let id = veriport(project, &["history"], "").1.split_whitespace().find(|word| word.len() >= 7 && word.chars().all(|c| c.is_ascii_hexdigit())).unwrap().to_string();
        veriport(project, &["rollback", &id], "")
    };
    let (ok, said) = back("port-live");
    assert!(!ok && said.contains("a run is working on it (live)"), "{said}");
    let (ok, said) = back("port-done");
    assert!(ok, "{said}");
    assert_eq!(fs::read_to_string(work.join("port-done/src/main.rs")).unwrap(), "fn main() {}\n");

    // 又启动了一次，还看不出做哪个：先不让退回。
    record("fresh", alive.id());
    fs::write(work.join("port-done/src/main.rs"), "fn main() { wrong }\n").unwrap();
    let (ok, said) = back("port-done");
    assert!(!ok && said.contains("not yet shown"), "{said}");
    let _ = alive.kill();
    let _ = alive.wait();
}

#[test]
fn the_page_moves_to_the_project_of_a_new_run_once_and_otherwise_stays_where_the_user_put_it() {
    let page = Page::open("follow");
    let work = page.home.join("work").canonicalize().unwrap();
    let runs = work.join(".veriport-runs");
    fs::create_dir_all(&runs).unwrap();
    let mut alive = Command::new("sleep").arg("60").spawn().unwrap();
    let record = |name: &str, minute: u32| {
        let file = |kind: &str| runs.join(format!("{name}.{kind}"));
        fs::write(file("jsonl"), "").unwrap();
        let run = json!({"id": name, "config": {"agent": "pi", "request": name}, "workdir": work, "pid": alive.id(), "started_at": format!("2026-01-02T03:{minute:02}:00+00:00"), "log": file("jsonl"), "errors": file("err"), "exit": file("exit")});
        fs::write(file("run.json"), run.to_string()).unwrap();
    };
    let init = |project: &str, run: &str| {
        assert!(Command::new(VERIPORT).arg("-C").arg(work.join(project)).args(["init", "--request", "x"]).env("HOME", &page.home).env("VERIPORT_RUN_ID", run).stdout(Stdio::null()).status().unwrap().success());
    };
    let token = page.enter().1["token"].as_str().unwrap().to_string();
    let parsed = |(status, body): (u16, String)| {
        assert_eq!(status, 200, "{body}");
        serde_json::from_str::<Value>(&body).unwrap()
    };
    // 页面隔一会儿才重读目录。
    let state = |query: &str| {
        std::thread::sleep(std::time::Duration::from_millis(1000));
        parsed(page.ask("GET", &format!("/api/state{query}"), "localhost", &token, ""))
    };
    let shown = |state: &Value| PathBuf::from(state["dir"].as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned();
    let switch = |project: &str| page.ask("POST", "/api/project", "localhost", &token, &json!({"dir": work.join(project)}).to_string());

    init("old", "gone");
    assert_eq!(shown(&state("")), "old");
    // 新任务启动了，还没有建出项目：不动。
    record("one", 1);
    assert_eq!(shown(&state("")), "old");
    init("new", "one");
    // 正在做决定时不换，离开那一页才换。
    assert_eq!(shown(&state("?hold=1")), "old");
    let now = state("");
    assert_eq!(shown(&now), "new");
    let listed: Vec<_> = now["projects"].as_array().unwrap().iter().map(|one| (one["name"].as_str().unwrap(), one["shown"] == true, one["running"] == true)).collect();
    assert_eq!(listed, [("new", true, true), ("old", false, false)]);

    // 使用者自己切走之后，同一次运行不再把它拉回来。
    assert_eq!(shown(&parsed(switch("old"))["state"]), "old");
    assert_eq!(shown(&state("")), "old");
    assert_eq!(switch("../elsewhere").0, 400);
    // 又一个新任务，再换一次。
    record("two", 2);
    init("newer", "two");
    assert_eq!(shown(&state("")), "newer");
    let _ = alive.kill();
    let _ = alive.wait();
}

#[test]
fn a_question_numbered_by_milestone_is_answered_on_the_page_and_in_the_terminal() {
    let page = Page::open("milestone-question");
    let port = page.home.join("work/port");
    let run = |args: &[&str]| Command::new(VERIPORT).arg("-C").arg(&port).args(args).env("HOME", &page.home).stdout(Stdio::null()).status().unwrap().success();
    assert!(run(&["init", "--request", "rewrite tool"]));
    let queue = port.join("decisions/queue.md");
    let text = fs::read_to_string(&queue).unwrap() + "| Q1 | one | A. x. B. y | | 2026 |\n| QM3-1 | two | A. keep. B. change | | 2026 |\n| QM3-2 | three | A. keep. B. change | | 2026 |\n";
    fs::write(&queue, text).unwrap();

    let token = page.enter().1["token"].as_str().unwrap().to_string();
    let state = || serde_json::from_str::<Value>(&page.ask("GET", "/api/state", "localhost", &token, "").1).unwrap();
    // 页面隔一会儿才读到新内容。
    let until = |ready: &dyn Fn(&Value) -> bool| {
        (0..60).find_map(|_| {
            let state = state();
            if ready(&state) {
                return Some(state);
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
            None
        }).expect("页面没有更新")
    };
    let listed = until(&|state| state["desk"]["items"].as_array().is_some_and(|items| items.len() == 3));
    let ids: Vec<&str> = listed["desk"]["items"].as_array().unwrap().iter().map(|item| item["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["Q1", "QM3-1", "QM3-2"]);

    let body = json!({"dir": listed["dir"], "id": "QM3-1", "revision": listed["desk"]["items"][1]["revision"], "decision": "B. change", "by": "Xu", "note": ""}).to_string();
    let original=fs::read_to_string(&queue).unwrap();
    fs::write(&queue,original.replace("| two |","| revised |")).unwrap();
    assert_eq!(page.ask("POST","/api/decide","localhost",&token,&body).0,400);
    fs::write(&queue,original).unwrap();
    let (status, said) = page.ask("POST", "/api/decide", "localhost", &token, &body);
    assert_eq!(status, 200, "{said}");
    assert!(run(&["decide", "QM3-2", "--decision", "A. keep.", "--by", "Xu"]));
    assert_eq!(page.ask("POST","/api/decide","localhost",&token,&body).0,400);
    assert!(!run(&["decide", "QM3-3", "--decision", "A", "--by", "Xu"]), "没有的编号不能决定");
    let rulings = fs::read_to_string(port.join("decisions/rulings.json")).unwrap();
    assert!(rulings.contains("QM3-1") && rulings.contains("QM3-2") && !rulings.contains("QM3-3"), "{rulings}");
}

#[test]
fn environment_changes_require_the_current_project_and_review() {
    let page=Page::open("environment");
    let token=page.enter().1["token"].as_str().unwrap().to_owned();
    let work=page.home.join("work");
    let port=work.join("port");
    assert!(Command::new(VERIPORT).arg("-C").arg(&port).args(["init","--request","test"]).env("VERIPORT_HOME",page.home.join(".config/veriport")).stdout(Stdio::null()).status().unwrap().success());
    fs::create_dir_all(port.join("src")).unwrap();
    fs::write(port.join("src/main.rs"),"fn main() {}").unwrap();
    let response=page.ask("POST","/api/workdir","localhost",&token,&json!({"path":port}).to_string());
    assert_eq!(response.0,200,"{}",response.1);
    let state=serde_json::from_str::<Value>(&response.1).unwrap()["state"].clone();
    let invoke=|state:&Value, action:Value,expected:u16|{
        let req=json!({"dir":state["dir"],"revision":state["environment"]["revision"],"action":action});
        let (code,data)=page.ask("POST","/api/environment","localhost",&token,&req.to_string());
        assert_eq!(code,expected,"{data}");
        serde_json::from_str::<Value>(&data).unwrap()
    };
    let marks=||["veriport/.publisher.busy","veriport/lock.json","validation/REPORT.md"].map(|name|fs::read(port.join(name)).ok());
    let before=marks();
    let audit=invoke(&state,json!({"op":"audit"}),200);
    assert!(audit["said"]["text"].as_str().unwrap().contains("veriport/lock.json"));
    assert_eq!(marks(),before);
    let remote=invoke(&state,json!({"op":"configure","preset":{"preset":"windows-linux","execution":{"ssh":"linux-worker"}}}),200);
    let after=&remote["state"];
    assert_eq!(after["environment"]["local_build"],false);
    assert_eq!(after["environment"]["local_evaluator"],false);
    let preview=json!({"op":"preview","scope":"build"});
    invoke(&state,preview.clone(),400);
    let mut other=after.clone();
    other["dir"]=json!("/not-the-open-project");
    invoke(&other,preview.clone(),400);
    let review=invoke(after,preview.clone(),200);
    assert!(review["said"]["text"].as_str().unwrap().contains("src/main.rs"));
    let authorize=|preview:&Value|json!({"op":"authorize","scope":"build","review":preview["said"]["review"][1]});
    fs::write(port.join("src/main.rs"),"fn main(){ }").unwrap();
    invoke(after,authorize(&review),400);
    let fresh=invoke(after,preview.clone(),200);
    invoke(after,authorize(&fresh),200);
    assert_eq!(invoke(after,preview,200)["said"]["review"],Value::Null);
    assert_eq!(page.ask("GET","/environment.js","localhost","","").0,200);
}
