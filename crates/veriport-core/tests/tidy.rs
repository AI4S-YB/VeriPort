//! 删除任务和清理文件夹：只动点名的，别的任务的一样不少。运行用假的记录，不启动任何 Agent。
#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};

use veriport_core::launch::{Config, Run, RUNS_DIR};
use veriport_core::{lang, owners, tidy, trash};

struct Desk {
    dir: PathBuf,
    work: PathBuf,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn write(path: PathBuf, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn hour(hour: u32) -> String {
    format!("2026-01-02T{hour:02}:00:00+00:00")
}

impl Desk {
    fn new(name: &str) -> Self {
        // 测试不往使用者的废纸篓里放东西，也不碰真实的配置目录。
        static ONCE: std::sync::Once = std::sync::Once::new();
        let base = std::env::temp_dir().join(format!("veriport-tidy-{}", std::process::id()));
        ONCE.call_once(|| {
            std::env::set_var(trash::TRASH_ENV, base.join("trash"));
            std::env::set_var("VERIPORT_HOME", base.join("home"));
        });
        lang::set_for_thread(lang::Lang::En);
        let dir = base.join(name);
        fs::create_dir_all(dir.join("work").join(RUNS_DIR)).unwrap();
        let dir = dir.canonicalize().unwrap();
        Self { work: dir.join("work"), dir }
    }

    /// 从 `from` 点到 `to` 点的一次 pi 运行；`to` 为空是还在运行，由 `pid` 顶替。
    fn run(&self, id: &str, session: &str, from: u32, to: Option<u32>, pid: u32) {
        let runs = self.work.join(RUNS_DIR);
        let file = |kind: &str| runs.join(format!("{id}.{kind}"));
        let config = Config { agent: "pi".into(), request: format!("port {id}"), ..Default::default() };
        let run = Run { id: id.into(), config, workdir: self.work.clone(), pid, started_at: hour(from), log: file("jsonl"), errors: file("err"), exit: file("exit"), session: None };
        write(file("run.json"), &serde_json::to_string(&run).unwrap());
        write(file("jsonl"), &format!("{{\"type\":\"session\",\"id\":\"{session}\",\"timestamp\":\"{}\"}}\n", hour(from)));
        self.session(session, from);
        if let Some(to) = to {
            write(file("exit"), "0\n");
            let at = std::time::SystemTime::from(chrono::DateTime::parse_from_rfc3339(&hour(to)).unwrap());
            for kind in ["jsonl", "exit"] {
                fs::File::options().write(true).open(file(kind)).unwrap().set_modified(at).unwrap();
            }
        }
    }

    fn session(&self, id: &str, at: u32) {
        write(self.work.join(RUNS_DIR).join(format!("pi-sessions/{id}.jsonl")), &format!("{{\"type\":\"session\",\"id\":\"{id}\",\"timestamp\":\"{}\"}}\n", hour(at)));
    }

    /// 一个项目，事件日志里各行是（点钟、角色、运行编号）。
    fn port(&self, name: &str, events: &[(u32, &str, &str)]) -> PathBuf {
        let root = self.work.join(name);
        write(root.join("veriport/guard.json"), "{}");
        let lines: String = events.iter().map(|(at, actor, run)| format!("{{\"time\":\"{}\",\"kind\":\"eval\",\"actor\":\"{actor}\",\"run\":\"{run}\"}}\n", hour(*at))).collect();
        write(root.join("veriport/events.jsonl"), &lines);
        write(root.join("target/CACHEDIR.TAG"), "Signature: 8a477f597d28d172789f06886806bc55");
        write(root.join("target/release/tool"), &"x".repeat(5000));
        root
    }

    fn has(&self, rel: &str) -> bool {
        fs::symlink_metadata(self.work.join(rel)).is_ok()
    }

    fn roots(&self, id: &str) -> Vec<PathBuf> {
        tidy::plan(&self.work, id).unwrap().ports.into_iter().map(|port| port.root).collect()
    }
}

struct Alive(Child);

impl Alive {
    fn new() -> Self {
        Self(Command::new("sleep").arg("60").spawn().unwrap())
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const OLD: &str = "20260102-010000000000-m";
const NEW: &str = "20260102-050000000000-m";

/// 两个先后做完的任务，各做一个项目；`beta` 是最近有动静的那个。
fn two_tasks(name: &str) -> Desk {
    let desk = Desk::new(name);
    desk.run(OLD, "aaaaaaaa-1", 1, Some(3), 1);
    desk.run(NEW, "bbbbbbbb-1", 5, Some(7), 1);
    desk.port("alpha", &[(2, "implementer", "")]);
    desk.port("beta", &[(6, "implementer", "")]);
    desk
}

fn mark(folder: &Path, file: &str, of: &Path) {
    write(folder.join("veriport/guard.json"), "{}");
    write(folder.join("veriport").join(file), &serde_json::json!({"of": of, "milestone": "M2"}).to_string());
}

#[test]
fn a_task_is_matched_to_its_own_project_not_to_the_latest_one() {
    let desk = two_tasks("match");
    assert_eq!(desk.roots(OLD), [desk.work.join("alpha")]);
    assert_eq!(desk.roots(NEW), [desk.work.join("beta")]);
    // 事件写明了编号就只看编号；研究者自己在那段时间里做的不算运行做的。
    desk.port("alpha", &[(6, "implementer", OLD), (6, "terminal", "")]);
    assert_eq!(desk.roots(OLD), [desk.work.join("alpha")]);
    assert_eq!(desk.roots(NEW), [desk.work.join("beta")]);
}

#[test]
fn deleting_the_record_alone_keeps_every_folder_and_the_other_task() {
    let desk = two_tasks("record");
    desk.session("role-of-old", 2);
    desk.session("role-of-new", 6);
    desk.session("nobody", 4);
    tidy::delete(&desk.work, OLD, &[]).unwrap();
    for gone in [format!("{OLD}.run.json"), format!("{OLD}.jsonl"), "pi-sessions/aaaaaaaa-1.jsonl".into(), "pi-sessions/role-of-old.jsonl".into(), format!("veriport-task-{OLD}")] {
        assert!(!desk.has(&format!("{RUNS_DIR}/{gone}")), "{gone}");
    }
    for kept in [format!("{NEW}.run.json"), format!("{NEW}.jsonl"), "pi-sessions/bbbbbbbb-1.jsonl".into(), "pi-sessions/role-of-new.jsonl".into(), "pi-sessions/nobody.jsonl".into()] {
        assert!(desk.has(&format!("{RUNS_DIR}/{kept}")), "{kept}");
    }
    assert!(desk.has("alpha/target/release/tool") && desk.has("beta"));
    assert!(tidy::plan(&desk.work, OLD).is_err());
    // 记录在废纸篓里，内容还在。
    let bundle = PathBuf::from(std::env::var_os(trash::TRASH_ENV).unwrap()).join(format!("veriport-task-{OLD}"));
    assert!(bundle.join(format!("{OLD}.run.json")).is_file());
}

#[test]
fn a_chosen_project_goes_with_its_copies_and_branches_and_nothing_else() {
    let desk = two_tasks("project");
    let alpha = desk.work.join("alpha");
    mark(&desk.work.join("alpha-shadow"), "shadow.json", &alpha);
    mark(&desk.work.join("alpha-M2"), "branch.json", &alpha);
    mark(&desk.work.join("alpha-shadow-M2"), "branch.json", &desk.work.join("alpha-shadow"));
    // 名字像、但不是它的；还有一个指到外面去的链接。
    write(desk.work.join("alpha-notes/mine.txt"), "keep");
    mark(&desk.work.join("beta-shadow"), "shadow.json", &desk.work.join("beta"));
    write(desk.dir.join("outside/data"), "keep");
    mark(&desk.dir.join("outside"), "shadow.json", &alpha);
    std::os::unix::fs::symlink(desk.dir.join("outside"), desk.work.join("alpha-link")).unwrap();

    let plan = tidy::plan(&desk.work, OLD).unwrap();
    let mut names: Vec<_> = plan.ports[0].folders.iter().map(|folder| folder.path.file_name().unwrap().to_str().unwrap()).collect();
    assert_eq!(names.remove(0), "alpha");
    names.sort();
    assert_eq!(names, ["alpha-M2", "alpha-shadow", "alpha-shadow-M2"]);

    // 不是这个任务的项目不收，什么都不动。
    let refused = tidy::delete(&desk.work, OLD, &[alpha.clone(), desk.work.join("beta")]).unwrap_err();
    assert!(refused.to_string().contains("not a project of this task"), "{refused}");
    assert!(desk.has("alpha") && desk.has(&format!("{RUNS_DIR}/{OLD}.run.json")));

    tidy::delete(&desk.work, OLD, &[alpha]).unwrap();
    for gone in ["alpha", "alpha-shadow", "alpha-M2", "alpha-shadow-M2"] {
        assert!(!desk.has(gone), "{gone}");
    }
    for kept in ["alpha-notes/mine.txt", "beta", "beta-shadow", "alpha-link"] {
        assert!(desk.has(kept), "{kept}");
    }
    assert!(desk.dir.join("outside/data").is_file());
}

#[test]
fn nothing_in_use_is_touched() {
    let desk = two_tasks("busy");
    let alive = Alive::new();
    const LIVE: &str = "20260102-080000000000-m";
    desk.run(LIVE, "cccccccc-1", 8, None, alive.0.id());
    let alpha = desk.work.join("alpha");
    assert!(tidy::delete(&desk.work, LIVE, &[]).unwrap_err().to_string().contains("still running"));
    // 刚启动，看不出做哪个项目：谁的文件夹都不能动，记录可以删。
    let error = tidy::delete(&desk.work, OLD, &[alpha.clone()]).unwrap_err().to_string();
    assert!(error.contains("not yet shown"), "{error}");
    assert!(tidy::clean(&desk.work, OLD).is_err() && desk.has("alpha/target"));

    // 看得出它在做 alpha：alpha 不能动，beta 可以。
    desk.port("alpha", &[(2, "implementer", ""), (9, "implementer", LIVE)]);
    let plan = tidy::plan(&desk.work, OLD).unwrap();
    assert_eq!(plan.ports[0].others, [format!("port {LIVE}")]);
    assert_eq!(plan.cache(), 0);
    assert!(tidy::delete(&desk.work, OLD, &[alpha]).unwrap_err().to_string().contains("a run is working on it"));
    assert!(desk.has("alpha") && desk.has(&format!("{RUNS_DIR}/{OLD}.run.json")));
    tidy::delete(&desk.work, NEW, &[desk.work.join("beta")]).unwrap();
    assert!(!desk.has("beta") && desk.has("alpha"));
}

#[test]
fn every_attempt_of_one_conversation_is_one_task() {
    let desk = two_tasks("attempts");
    const AGAIN: &str = "20260102-090000000000-m";
    desk.run(AGAIN, "aaaaaaaa-1", 9, Some(10), 1);
    let plan = tidy::plan(&desk.work, AGAIN).unwrap();
    assert_eq!((plan.attempts, plan.ports.len()), (2, 1));
    assert!(plan.ports[0].others.is_empty());
    tidy::delete(&desk.work, AGAIN, &[]).unwrap();
    assert!(!desk.has(&format!("{RUNS_DIR}/{OLD}.run.json")) && !desk.has(&format!("{RUNS_DIR}/{AGAIN}.run.json")) && desk.has(&format!("{RUNS_DIR}/{NEW}.run.json")));
}

#[test]
fn cleaning_removes_only_what_cargo_marked_as_a_cache() {
    let desk = two_tasks("clean");
    mark(&desk.work.join("alpha-shadow"), "shadow.json", &desk.work.join("alpha"));
    write(desk.work.join("alpha-shadow/target/notes.txt"), "not a build cache");
    let expected = tidy::plan(&desk.work, OLD).unwrap().cache();
    assert!(expected > 5000);
    assert_eq!(tidy::clean(&desk.work, OLD).unwrap(), expected);
    assert!(!desk.has("alpha/target") && desk.has("alpha/veriport/guard.json"));
    assert!(desk.has("alpha-shadow/target/notes.txt") && desk.has("beta/target"));
}

#[test]
fn the_working_directory_itself_is_not_deleted() {
    let desk = Desk::new("itself");
    desk.run(OLD, "aaaaaaaa-1", 1, Some(3), 1);
    desk.port("", &[(2, "implementer", "")]);
    let plan = tidy::plan(&desk.work, OLD).unwrap();
    assert!(plan.ports[0].fixed && plan.cache() > 0);
    assert!(tidy::delete(&desk.work, OLD, &[desk.work.clone()]).is_err());
    assert!(desk.has("veriport/guard.json") && desk.has(&format!("{RUNS_DIR}/{OLD}.run.json")));
}

#[test]
fn results_open_the_project_of_the_run_that_was_clicked() {
    let desk = two_tasks("results");
    let of = |id: &str| owners::projects_of_runs(&desk.work).get(id).cloned();
    // beta 最近有动静，旧任务打开的仍是 alpha。
    assert_eq!((of(OLD), of(NEW)), (Some(desk.work.join("alpha")), Some(desk.work.join("beta"))));
    // 刚启动、还没有留下记录的不猜。
    let alive = Alive::new();
    const FRESH: &str = "20260102-080000000000-m";
    desk.run(FRESH, "cccccccc-1", 8, None, alive.0.id());
    assert_eq!(of(FRESH), None);
    // 接着做的运行还没有自己的记录，也知道是同一个任务的项目。
    const AGAIN: &str = "20260102-090000000000-m";
    desk.run(AGAIN, "aaaaaaaa-1", 9, None, alive.0.id());
    assert_eq!(of(AGAIN), Some(desk.work.join("alpha")));
    // 碰过不止一个项目时，写明了编号的那个算数。
    desk.port("beta", &[(6, "implementer", OLD), (2, "implementer", ""), (2, "implementer", ""), (6, "implementer", NEW)]);
    assert_eq!(of(OLD), Some(desk.work.join("beta")));
}

#[test]
fn a_second_implementation_is_never_taken_for_the_project() {
    let desk = two_tasks("copy");
    let alpha = desk.work.join("alpha");
    // 副本有自己的事件日志，而且比原项目的还长、还新。
    desk.port("alpha-shadow", &[(2, "implementer", OLD), (2, "implementer", OLD), (2, "implementer", OLD)]);
    mark(&desk.work.join("alpha-shadow"), "shadow.json", &alpha);
    assert_eq!(owners::projects_of_runs(&desk.work).get(OLD), Some(&alpha));
    let plan = tidy::plan(&desk.work, OLD).unwrap();
    assert_eq!(plan.ports.iter().map(|port| (&port.root, port.folders.len())).collect::<Vec<_>>(), [(&alpha, 2)]);
}

#[test]
fn tasks_running_side_by_side_keep_their_own_project() {
    let desk = Desk::new("side");
    let alive = Alive::new();
    desk.run(OLD, "aaaaaaaa-1", 1, None, alive.0.id());
    desk.run(NEW, "bbbbbbbb-1", 5, None, alive.0.id());
    // 旧版留下的事件没有运行编号；先建的项目动静更多，而且两次运行同时在进行。
    let made = |name: &str, at: u32, request: &str, later: &[u32]| {
        let root = desk.port(name, &later.iter().map(|at| (*at, "implementer", "")).collect::<Vec<_>>());
        let log = root.join("veriport/events.jsonl");
        let rest = fs::read_to_string(&log).unwrap();
        write(log, &format!("{{\"time\":\"{}\",\"kind\":\"init\",\"actor\":\"terminal\",\"detail\":\"{request}\"}}\n{rest}", hour(at)));
        root
    };
    let alpha = made("alpha", 2, &format!("port {OLD}"), &[6, 7, 8, 9]);
    let beta = made("beta", 6, &format!("port {NEW}"), &[7]);
    let of = |id: &str| owners::projects_of_runs(&desk.work).get(id).cloned();
    assert_eq!((of(OLD), of(NEW)), (Some(alpha.clone()), Some(beta.clone())));
    // 删除一个时不会把另一个的项目列出来。
    assert_eq!((desk.roots(OLD), desk.roots(NEW)), (vec![alpha], vec![beta.clone()]));
    // 前后脚启动时看任务怎么写的，不看谁后启动。
    let gamma = made("gamma", 7, &format!("port {OLD}"), &[7, 8, 9, 10, 11, 12]);
    assert_eq!((desk.roots(NEW), of(OLD)), (vec![beta], Some(gamma)));
}
