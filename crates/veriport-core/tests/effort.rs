//! 及时脱困：没有进展就逐级换路，直到标成受阻；性能达标就停；预算由工具执行。
#![cfg(unix)]

use std::fs;

use veriport_core::branches::{self, Merge};
use veriport_core::findings::{self, Class};
use veriport_core::guard::{evaluate_hook, Decision, HookInput};
use veriport_core::{attest, decide, effort, lock, template, Project};

fn write(project: &Project, rel: &str, text: &str) {
    let path = project.path(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(project: &Project, rel: &str) -> String {
    fs::read_to_string(project.path(rel)).unwrap()
}

/// 两个互不依赖的里程碑。M1 有 a、b 两个用例：`src/<用例>.sh` 要打印出十行自己的名字。
/// `contract` 是对契约的改动。
fn project(name: &str, contract: &[(&str, &str)]) -> Project {
    let dir = std::env::temp_dir().join(format!("veriport-effort-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let root = fs::canonicalize(dir).unwrap().join("tool-rs");
    template::init(&root, "rewrite tool").unwrap();
    let project = Project::discover(&root).unwrap();
    let mut text = read(&project, "veriport/contract.yaml").replacen("  name: \"\"", "  name: tool", 1);
    for (from, to) in contract {
        assert!(text.contains(from), "{from}");
        text = text.replacen(from, to, 1);
    }
    write(&project, "veriport/contract.yaml", &text);
    write(
        &project,
        "veriport/milestones.yaml",
        "milestones:\n  - { id: M1, title: one, needs: [], oracle: o, acceptance: a }\n  - { id: M2, title: two, needs: [], oracle: o, acceptance: a }\n",
    );
    write(&project, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"\"\nunit: \"\"\nbin: src/tool.sh\n");
    write(&project, "tests/fixtures/x/in.txt", "x\n");
    let mut cases = "cases:\n".to_string();
    for id in ["a", "b"] {
        write(&project, &format!("tests/oracle/{id}/out.txt"), &format!("{id}\n").repeat(10));
        cases += &format!("  - id: {id}\n    milestone: M1\n    input: tests/fixtures/x\n    run: \"sh {{bin}} {id} {{out}}\"\n    outputs:\n      - {{ path: out.txt, oracle: tests/oracle/{id}/out.txt }}\n");
    }
    write(&project, "tests/acceptance/cases/m1.yaml", &cases);
    lock::approve(&project, "auto").unwrap();
    lock::seal(&project).unwrap();
    project
}

/// 用例 a、b 各有几行是对的。
fn state(own: &Project, a: usize, b: usize) {
    write(own, "src/tool.sh", "sh \"$(dirname \"$0\")/$1.sh\" > \"$2/out.txt\"\n");
    for (id, right) in [("a", a), ("b", b)] {
        write(own, &format!("src/{id}.sh"), &format!("i=0; while [ $i -lt 10 ]; do if [ $i -lt {right} ]; then echo {id}; else echo wrong$i; fi; i=$((i+1)); done\n"));
    }
    effort::observe(own, &attest::evaluate_local(own, "auto", false).unwrap().body().unwrap().outcome).unwrap();
}

/// 把 M1 交给实现 Agent；不放行时返回理由。
fn call(own: &Project) -> Option<String> {
    effort::on_delegate(own, "implementer", "Implement M1").unwrap()
}

/// 改发现记录文件头里的一项。
fn set_field(text: &str, key: &str, value: &str) -> String {
    let lines: Vec<String> = text.lines().map(|line| if line.starts_with(&format!("{key}:")) { format!("{key}: {value}") } else { line.to_string() }).collect();
    lines.join("\n") + "\n"
}

fn status(project: &Project) -> String {
    project.state().unwrap().milestones["M1"].clone()
}

fn open(project: &Project) -> Project {
    Project { root: branches::start(project, "M1", 2).unwrap() }
}

#[test]
fn trading_one_failure_for_another_is_not_progress() {
    let p = project("swap", &[]);
    // 队列里已经有两种编号；工具自己加的接着 Q4 往下排，不受里程碑编号影响。
    let queue = p.path("decisions/queue.md");
    let old = fs::read_to_string(&queue).unwrap();
    fs::write(&queue, old + "| Q4 | a | | | |\n| QM3-7 | b | | | |\n").unwrap();
    let own = open(&p);
    assert_eq!(call(&own), None);
    state(&own, 10, 0);
    assert_eq!(call(&own), None, "a 第一次通过");
    state(&own, 0, 10);
    assert_eq!(call(&own), None, "b 第一次通过");
    // 从这里起只是来回换。
    for turn in 0..2 {
        state(&own, 10 * (1 - turn), 10 * turn);
        assert_eq!(call(&own), None, "{turn}");
    }
    state(&own, 10, 0);
    let first = call(&own).unwrap();
    assert!(first.contains("triager") && first.contains("b/differential"), "{first}");
    assert_eq!(call(&own), None, "只拒绝一次");
    state(&own, 0, 10);
    let second = call(&own).unwrap();
    assert!(second.contains("exactly one"), "{second}");
    assert_eq!(call(&own), None);
    assert_eq!(status(&p), "in_progress");
    state(&own, 10, 0);
    let third = call(&own).unwrap();
    assert!(third.contains("blocked") && third.contains("Q5"), "{third}");
    assert!(call(&own).is_some(), "一直不放行");
    assert_eq!(status(&p), "blocked");
    // 名额让出来了，别的接着做。
    assert_eq!(branches::plan(&p, 1).unwrap().free, 1);
    assert_eq!(effort::on_delegate(&Project { root: branches::start(&p, "M2", 1).unwrap() }, "implementer", "Implement M2").unwrap(), None);

    // 研究者在“决定”页看到它，有两个选项。
    let item = decide::items(&p).unwrap().into_iter().find(|item| item.id == "Q5").unwrap();
    assert_eq!(item.choices.len(), 2, "{item:?}");
    assert!(item.title.contains("M1"), "{}", item.title);
    veriport_core::rulings::decide(&p, "Q5", &item.choices[1].key, "xu", "").unwrap();
    assert!(call(&own).is_some(), "选了先放着");
    veriport_core::rulings::decide(&p, "Q5", &item.choices[0].key, "xu", "").unwrap();
    assert_eq!(call(&own), None);
    assert_eq!(status(&p), "in_progress");
    state(&own, 10, 10);
    branches::review(&p, "M1", &[]).unwrap();
    assert!(matches!(branches::merge(&p, "M1", "auto").unwrap(), Merge::Done { .. }));
}

#[test]
fn getting_closer_counts_until_it_only_creeps() {
    let p = project("closer", &[]);
    let own = open(&p);
    assert_eq!(call(&own), None);
    // 差 20、10（其中一项减半）、5……：每次都算进展。
    for right in [0, 5, 8] {
        state(&own, right, 0);
        assert_eq!(call(&own), None, "{right}");
        assert_eq!(effort::all(&p)["M1"].idle, u32::from(right == 0), "{right}");
    }
    // 只多对一行，不到一半的一半：不算，一直这样磨下去会被喊停。
    write(&own, "src/b.sh", "echo b\n");
    for expected in [1, 2] {
        state(&own, 8, 1);
        assert_eq!(call(&own), None);
        assert_eq!(effort::all(&p)["M1"].idle, expected);
    }
    state(&own, 8, 2);
    assert!(call(&own).is_some());
}

#[test]
fn a_finding_that_keeps_coming_back_is_noticed_after_the_merge() {
    let p = project("after", &[]);
    let own = open(&p);
    assert_eq!(call(&own), None);
    state(&own, 10, 10);
    branches::review(&p, "M1", &[]).unwrap();
    branches::merge(&p, "M1", "auto").unwrap();
    let finding = |status: &str| {
        let path = findings::create(&p, "holdout differs", Class::Bug).unwrap();
        let mut text = fs::read_to_string(&path).unwrap();
        for (key, value) in [("source", "\"crosscheck:p/candidate-wrong/out\""), ("milestone", "\"M1\""), ("status", status)] {
            text = set_field(&text, key, value);
        }
        fs::write(&path, text).unwrap();
        path
    };
    let first = finding("open");
    // 分支里的检查全过，但发现还在。
    let own = open(&p);
    assert_eq!(call(&own), None);
    fs::write(&first, set_field(&fs::read_to_string(&first).unwrap(), "status", "fixed")).unwrap();
    finding("open");
    assert_eq!(call(&own), None);
    assert_eq!(effort::all(&p)["M1"].idle, 0, "第一次关掉算进展");
    // 同一个来源又关又开。
    for _ in 0..2 {
        finding("fixed");
        assert_eq!(call(&own), None);
    }
    finding("fixed");
    let reason = call(&own).unwrap();
    assert!(reason.contains("F000"), "{reason}");
}

#[test]
fn a_call_with_nothing_wrong_is_not_counted() {
    let p = project("clean", &[]);
    let own = open(&p);
    assert_eq!(call(&own), None);
    state(&own, 10, 10);
    for _ in 0..6 {
        assert_eq!(call(&own), None);
    }
    // 从来没有评估过的分支则要数。
    let p = project("never", &[]);
    let own = open(&p);
    let refused = (0..4).filter(|_| call(&own).is_some()).count();
    assert_eq!(refused, 1);
}

#[test]
fn the_contracts_iterations_are_enforced() {
    let p = project("budget", &[("max_iterations: 0", "max_iterations: 2")]);
    let own = open(&p);
    state(&own, 10, 0);
    branches::review(&p, "M1", &[]).unwrap();
    for round in 1..=2 {
        assert_eq!(call(&own), None);
        assert!(matches!(branches::merge(&p, "M1", "auto").unwrap(), Merge::Failed { .. }));
        assert_eq!(p.state().unwrap().iteration, round);
    }
    assert!(call(&own).unwrap().contains("budget of 2"));
    assert!(effort::on_delegate(&p, "perf", "").unwrap().is_some());
    assert_eq!(effort::on_delegate(&p, "triager", "").unwrap(), None);
    assert!(branches::start(&p, "M2", 2).unwrap_err().to_string().contains("budget"));
    assert!(veriport_core::report::summarize(&p).unwrap().blockers.iter().any(|blocker| blocker.contains("budget of 2")));
}

#[test]
fn the_perf_agent_stops_at_the_target_or_when_nothing_helps() {
    let p = project("perf", &[]);
    let edit = |role: &str, rel: &str| {
        evaluate_hook(&HookInput {
            cwd: p.root.to_string_lossy().into_owned(),
            tool_name: "Edit".into(),
            tool_input: serde_json::json!({"file_path": p.path(rel)}),
            agent_type: Some(format!("veriport:{role}")),
            ..Default::default()
        })
    };
    let own = open(&p);
    state(&own, 10, 10);
    branches::review(&p, "M1", &[]).unwrap();
    branches::merge(&p, "M1", "auto").unwrap();
    let outcome = attest::evaluate_local(&p, "auto", false).unwrap().body().unwrap().outcome;
    let timed = |time: f64, reference: f64, broken: bool| {
        let mut outcome = outcome.clone();
        outcome.metrics.time_ratio = Some(time);
        outcome.metrics.memory_ratio = Some(0.5);
        outcome.metrics.reference_seconds = Some(reference);
        outcome.results[0].passed = !broken;
        effort::observe(&p, &outcome).unwrap();
    };
    let calls = |count: usize| (0..count).for_each(|_| assert_eq!(effort::on_delegate(&p, "perf", "").unwrap(), None));
    assert_eq!(edit("perf", "src/a.sh"), Decision::Allow, "还没有计时");
    timed(0.2, 0.05, false);
    assert_eq!(edit("perf", "src/a.sh"), Decision::Allow, "太短，不作判定");
    let mut partial = outcome.clone();
    partial.metrics.time_ratio = Some(0.3);
    partial.metrics.reference_seconds = Some(30.0);
    partial.metrics.memory_ratio = None;
    effort::observe(&p, &partial).unwrap();
    assert_eq!(edit("perf", "src/a.sh"), Decision::Allow, "缺少 RSS 时不能声称已达标");
    timed(2.0, 10.0, false);
    calls(1);
    timed(1.2, 10.0, false);
    calls(2);
    assert_eq!(edit("perf", "src/a.sh"), Decision::Allow, "只有一次没变快");
    timed(1.19, 10.0, false);
    calls(1);
    let Decision::Deny(reason) = edit("perf", "src/a.sh") else { panic!() };
    assert!(reason.contains("DIAGNOSIS"), "{reason}");
    timed(0.9, 10.0, false);
    let Decision::Deny(reason) = edit("perf", "Cargo.toml") else { panic!() };
    assert!(reason.contains("already meets"), "{reason}");
    // 诊断和建议照常写，实现 Agent 不受影响，弄坏了要能修。
    assert_eq!(edit("perf", "benchmarks/DIAGNOSIS.md"), Decision::Allow);
    assert_eq!(edit("implementer", "src/a.sh"), Decision::Allow);
    timed(0.9, 10.0, true);
    assert_eq!(edit("perf", "src/a.sh"), Decision::Allow);
    // 记录只由工具写。
    assert!(matches!(edit("implementer", effort::FILE), Decision::Deny(_)));
}
