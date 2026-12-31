//! 端到端检查：初始化、批准、封存、篡改检测、发现分类和读写防护。

use std::fs;
use std::path::{Path, PathBuf};

use veriport_core::findings::{self, Class};
use veriport_core::events::{self, EvalBrief, Group};
use veriport_core::guard::{evaluate_hook, inspect_hook, Decision, HookInput};
use veriport_core::report::{self, Verdict};
use veriport_core::{lock, rulings, template, Project};

/// 每个测试一个独立的临时项目，契约和里程碑已填好。
fn project(name: &str) -> Project {
    let dir = std::env::temp_dir().join(format!("veriport-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    template::init(&dir, "用 Rust 重写 bwa").unwrap();

    let contract = dir.join("veriport/contract.yaml");
    let text = fs::read_to_string(&contract).unwrap().replace("\r\n", "\n");
    assert!(text.contains("request: \"用 Rust 重写 bwa\""));
    // 版本号故意不加引号：YAML 会把它读成数字，解析不能因此失败。
    fs::write(&contract, text.replacen("  name: \"\"\n  version: \"\"", "  name: bwa\n  version: 0.7", 1)).unwrap();
    fs::write(
        dir.join("veriport/milestones.yaml"),
        "milestones:\n  - id: M1\n    title: 读取索引\n    oracle: 索引文件\n    acceptance: m1\n",
    )
    .unwrap();
    Project::discover(&dir).unwrap()
}

fn write(project: &Project, rel: &str, text: &str) {
    let path = project.path(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn hook(project: &Project, agent: Option<&str>, tool: &str, input: serde_json::Value) -> Decision {
    evaluate_hook(&HookInput {
        cwd: project.root.to_string_lossy().into_owned(),
        tool_name: tool.to_string(),
        tool_input: input,
        agent_type: agent.map(str::to_string),
        agent_id: None,
        hook_event_name: None,
    })
}

fn denied(decision: Decision) -> bool {
    matches!(decision, Decision::Deny(_))
}

#[test]
fn independent_auditor_is_read_only_even_with_an_older_guard() {
    let p = project("audit-guard");
    let guard = p.path("veriport/guard.json");
    let old = fs::read_to_string(&guard).unwrap().replace("\"auditor\", ", "");
    fs::write(&guard, old).unwrap();
    let role = Some("veriport:auditor");
    let path = |s: &str| serde_json::json!({"file_path": s});
    for file in ["AGENTS.md", "src/main.rs", "tests/acceptance/cases/m1.yaml", "tests/oracle/run/stdout.txt"] {
        assert_eq!(hook(&p, role, "Read", path(file)), Decision::Allow, "{file}");
        assert!(denied(hook(&p, role, "Edit", path(file))));
    }
    for file in ["../other/src/lib.rs", "holdout/x", "decisions/rulings.json", "veriport/evaluator.yaml", ".git/config", "src/../../private", "src/.env", "src/private.key"] {
        assert!(denied(hook(&p, role, "Read", path(file))), "{file}");
    }
    assert_eq!(hook(&p, role, "Grep", serde_json::json!({"path":"src","pattern":"include_str"})), Decision::Allow);
    assert!(denied(hook(&p, role, "Glob", serde_json::json!({"path":"src","pattern":"../holdout/**"}))));
    for tool in ["Write","Bash","PowerShell","Task","Agent","NotebookEdit","Unknown"] {
        assert!(denied(hook(&p, role, tool, serde_json::json!({"command":"veriport branch review M1 --met","file_path":"src/a.rs"}))), "{tool}");
    }
}

#[test]
fn claude_auditor_launched_from_parent_is_bound_to_one_direct_child() {
    let left = project("auditor-left");
    let right = project("auditor-right");
    let attempt = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let read = |p: &Project, path: &str, call: &str| evaluate_hook(&HookInput {
        cwd: left.root.parent().unwrap().to_string_lossy().into_owned(),
        tool_name: "Read".into(),
        tool_input: serde_json::json!({"file_path":p.path(path)}),
        agent_type: Some("veriport:auditor".into()),
        agent_id: (!call.is_empty()).then(|| format!("audit-{attempt}-{call}")),
        ..Default::default()
    });
    assert!(denied(read(&left, "AGENTS.md", "")));
    assert!(denied(read(&left, "src/main.rs", "a")));
    assert_eq!(read(&left, "AGENTS.md", "a"), Decision::Allow);
    assert_eq!(read(&left, "src/main.rs", "a"), Decision::Allow);
    assert!(denied(read(&left, "holdout/x", "a")));
    assert!(denied(read(&right, "AGENTS.md", "a")));
    assert!(denied(read(&right, "src/main.rs", "a")));
    assert_eq!(read(&right, "AGENTS.md", "b"), Decision::Allow);
    assert_eq!(read(&right, "src/main.rs", "b"), Decision::Allow);
}

#[test]
fn production_paths_gate_publication_but_tests_and_comments_do_not() {
    use veriport_core::oversight::*;
    let p = project("audit-dependency");
    write(&p, "tests/acceptance/candidate.yaml","sources: ['src/**', 'tests/unit/**', 'build.rs']\n");
    write(&p, "src/main.rs", r#"
        fn main() {
            let dir = Path::new(".").join("tests").join("fixtures");
            let _ = std::fs::read_dir(dir);
            let _ = std::fs::read_to_string(r"veriport\branch.json");
        }
    "#);
    write(&p,"build.rs",r#"fn main(){ let _ = include_str!(concat!("../tests/", "oracle/key")); }"#);
    let inspection = scan(&p).unwrap();
    assert_eq!(inspection.signals.len(),3,"{inspection:?}");
    assert!(inspection.signals.iter().any(|s| s.evidence.contains("main.rs:3")));
    assert!(require_portable_code(&p).is_err());
    assert!(events::load(&p).iter().any(|e| e.actor=="auditor" && e.kind=="oversight-pause"));
    write(&p, "src/main.rs", r#"
        // std::fs::read("tests/oracle/out")
        #[cfg(test)] mod cases { fn probe() { std::fs::read("tests/fixtures/sample"); } }
        #[cfg(all(unix, test))] const SAMPLE: &str = include_str!("tests/fixtures/sample");
        fn main() { println!("tests/fixtures"); let _ = std::fs::read(std::env::args().nth(1).unwrap()); }
    "#);
    write(&p,"build.rs","fn main() {}");
    write(&p,"tests/unit/t.rs",r#"fn unit(){include_str!("tests/oracle/out");}"#);
    assert!(scan(&p).unwrap().signals.is_empty());
    require_portable_code(&p).unwrap();
    record_review(&p,"[Subagent hand-back] report\n  [RESEARCH] R0001 only the researcher decides\nagentId: abc");
    record_review(&p,"");
    let events = events::load(&p);
    assert_eq!(events.last().unwrap().kind,"oversight-incomplete");
    assert!(events.iter().any(|e|e.kind=="oversight-research"));
    assert!(!p.path("decisions/rulings.json").exists());
}

#[test]
fn oversight_routes_public_failures_and_keeps_logs_and_holdouts_private() {
    use veriport_core::{eval::{CheckResult, Layer}, oversight::{checks_to_signals, Action}, science::Evidence};
    let failure = |layer, detail: &str| CheckResult {
        case: "c1".into(), milestone: "M1".into(), layer, name: "output".into(),
        passed: false, matched: 0, total: 1, stage: "".into(), detail: detail.into(), science: None,
    };
    let mut science = failure(Layer::Science, "private output");
    science.science = Some(Evidence {
        inherited: true, source: "private output".into(), reference_passed: false,
        issues: vec!["R0001".into()], mutations: vec![], basis: None,
    });
    let mut hidden = failure(Layer::Holdout, "private holdout output");
    hidden.case = "private case".into();
    let signals = checks_to_signals(false, &[
        hidden, science, failure(Layer::Differential, "Exec format error: private"),
        failure(Layer::Metamorphic, "missing output or unavailable reference replay"),
        failure(Layer::Differential, "expected /mnt/c/private"),
        failure(Layer::Differential, "private unknown problem"),
    ]);
    assert_eq!(signals.iter().map(|s| (s.code, s.action)).collect::<Vec<_>>(), [
        ("build_failed", Action::Repair), ("reference_discrepancy", Action::Research),
        ("execution_host", Action::Pause), ("reference_replay", Action::Pause),
        ("path_mismatch", Action::Repair), ("check_failed", Action::Repair),
    ]);
    assert!(signals[1].evidence.contains("R0001"));
    assert!(!serde_json::to_string(&signals).unwrap().contains("private"));
}

#[test]
fn oversight_flags_retries_and_host_paths_without_claiming_a_test_dependency() {
    use veriport_core::{effort, oversight};
    let p = project("audit-host");
    write(&p, "tests/acceptance/candidate.yaml", "sources: ['src/**']\n");
    write(&p, "src/main.rs", r#"fn main(){let _ = Path::new("/mnt/c/Users/person/tool");}"#);
    write(&p, effort::FILE, r#"{"milestones":{"M1":{"idle":3},"M2":{"idle":1}}}"#);
    let inspection = oversight::inspect(&p).unwrap();
    assert_eq!(inspection.signals.iter().map(|s|s.code).collect::<Vec<_>>(), ["host_path","stalled"]);
    assert!(!inspection.describe().contains("person"));
    assert!(inspection.signals[1].evidence.contains("M1"));
    oversight::require_portable_code(&p).unwrap();
}

fn file(path: &str) -> serde_json::Value {
    serde_json::json!({ "file_path": path })
}

#[test]
fn cross_tool_paths_are_checked_on_the_host_that_will_open_them() {
    let p = project("native-paths");
    let shell = |command: &str| hook(&p, Some("profiler"), "Bash", serde_json::json!({ "command": command }));
    let read = hook(&p, Some("profiler"), "Read", file("/tmp/gap_repo.json"));
    let python = shell(r#"uv run --python 3.12 --no-project python -c "import json; json.load(open('/tmp/gap_repo.json'))""#);
    for decision in [read, python] {
        if cfg!(windows) {
            assert!(matches!(decision, Decision::Deny(ref reason) if reason.contains("target/veriport-tmp")), "{decision:?}");
        } else {
            assert_eq!(decision, Decision::Allow);
        }
    }
    assert_eq!(shell("cp /tmp/gap_repo.json target/veriport-tmp/data.json"), Decision::Allow);
    assert_eq!(hook(&p, Some("profiler"), "Read", file("target/veriport-tmp/data.json")), Decision::Allow);
    assert_eq!(shell(r#"python -c "print(open('target/veriport-tmp/data.json').read())""#), Decision::Allow);
    assert!(denied(hook(&p, Some("implementer"), "Read", file("target/veriport-tmp/../../holdout/input"))));
}

#[test]
fn approval_happens_once_and_tampering_is_detected() {
    // 这些断言核对的是中文输出；英文输出另有测试。
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let p = project("lock");
    assert_eq!(report::summarize(&p).unwrap().verdict, Verdict::NotApproved);

    lock::approve(&p, "auto").unwrap();
    assert!(lock::approve(&p, "auto").is_err(), "第二次批准必须被拒绝");

    write(&p, "tests/oracle/m1/out.sam", "reference\n");
    let sealed = lock::seal(&p).unwrap();
    assert!(sealed.contains(&"tests/oracle/m1/out.sam".to_string()));
    assert!(lock::seal(&p).unwrap().is_empty(), "已封存的文件不会重复封存");
    assert!(lock::check(&p).unwrap().intact());

    // 改动已封存的参考结果：seal 不会替它更新哈希，check 必须发现。
    write(&p, "tests/oracle/m1/out.sam", "edited\n");
    assert!(lock::seal(&p).is_err(), "完整性已损坏时禁止继续封存");
    let check = lock::check(&p).unwrap();
    assert_eq!(check.modified, vec!["tests/oracle/m1/out.sam".to_string()]);
    assert_eq!(report::summarize(&p).unwrap().verdict, Verdict::Tampered);

    // 改动契约同样会被发现。
    write(&p, "tests/oracle/m1/out.sam", "reference\n");
    let contract = fs::read_to_string(p.path("veriport/contract.yaml")).unwrap();
    write(&p, "veriport/contract.yaml", &contract.replace("max_open_bugs: 0", "max_open_bugs: 99"));
    assert_eq!(lock::check(&p).unwrap().modified, vec!["veriport/contract.yaml".to_string()]);
}

#[test]
fn only_a_ruling_makes_a_difference_acceptable() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let p = project("findings");
    lock::approve(&p, "auto").unwrap();

    findings::create(&p, "MAPQ 不一致", Class::Bug).unwrap();
    let acceptable = findings::create(&p, "插入片段估计随批大小变化", Class::Acceptable).unwrap();
    let defect = findings::create(&p, "参考软件与论文不符", Class::ReferenceDefect).unwrap();
    let excused = findings::create(&p, "末位小数不同", Class::Acceptable).unwrap();

    // 没有裁决的“可接受”和“参考缺陷”都按未分类计。
    let summary = report::summarize(&p).unwrap();
    assert_eq!((summary.open_bugs, summary.untriaged), (1, 3));
    assert_eq!(summary.awaiting_ruling().len(), 3);

    // 文件里的 decided_by 是 Agent 填的，写谁的名字都不算。
    let fill = |path: &Path, by: &str| {
        let text = fs::read_to_string(path).unwrap();
        let text = text
            .replacen("decided_by: \"\"", &format!("decided_by: {by}"), 1)
            .replacen("evidence: \"\"", "evidence: \"两次运行见 tests/oracle/_determinism/a.txt；decisions/0001.md\"", 1);
        fs::write(path, text).unwrap();
    };
    fill(&acceptable, "auto");
    fill(&defect, "研究者");
    fill(&excused, "Xu");
    assert_eq!(report::summarize(&p).unwrap().untriaged, 3);

    // auto 只在证据指向确实存在的参考结果时算数。
    write(&p, "tests/oracle/_determinism/a.txt", "run 1\n");
    let summary = report::summarize(&p).unwrap();
    assert_eq!(summary.untriaged, 2);
    assert_eq!(summary.in_class(Class::Acceptable).len(), 1);

    // 研究者的决定由 veriport decide 记下，之后才算数；报告里的裁决人是记录里的那个人。
    assert!(rulings::decide(&p, "F0003", "reference-defect", "auto", "").is_err());
    assert!(rulings::decide(&p, "F0003", "keep", "Xu", "").is_err(), "发现只能裁决为 acceptable、reference-defect 或 bug");
    rulings::decide(&p, "F0003", "reference-defect", "Xu", "与论文公式 3 不符").unwrap();
    let summary = report::summarize(&p).unwrap();
    assert_eq!(summary.untriaged, 1);
    let ruled = &summary.in_class(Class::ReferenceDefect)[0];
    assert_eq!((ruled.decided_by.as_str(), ruled.problems.len()), ("Xu", 0));
    let text = report::render(&summary);
    assert!(text.contains("研究者 Xu 裁决") && text.contains("按未分类计：F0004"), "{text}");

    // 研究者认定是 bug 的，文件里写什么类别都算 bug。
    rulings::decide(&p, "F0004", "bug", "Xu", "").unwrap();
    let summary = report::summarize(&p).unwrap();
    assert_eq!((summary.open_bugs, summary.untriaged), (2, 0));

    // 待裁决事项同样只认 veriport decide。
    write(&p, "decisions/queue.md", "| 编号 | 问题 |\n|---|---|\n| Q1 | 分母用哪个基因组 |\n| Q2 | 是否比对标准错误 |\n");
    assert_eq!(rulings::questions(&p), ["Q1", "Q2"]);
    assert_eq!(report::summarize(&p).unwrap().pending_decisions, 2);
    rulings::decide(&p, "Q1", "a：保持 hg19", "Xu", "").unwrap();
    let summary = report::summarize(&p).unwrap();
    assert_eq!((summary.pending_decisions, summary.decided_questions.len()), (1, 1));

    // 决定的记录，Agent 不能运行 decide 来写，也不能在命令里碰它。
    for command in [
        "veriport decide F0002 --decision acceptable --by Xu",
        "cat decisions/rulings.json",
        "python3 -c \"open('decisions/rulings.json','a').write('x')\"",
    ] {
        for agent in [None, Some("veriport:triager")] {
            assert!(denied(hook(&p, agent, "Bash", serde_json::json!({ "command": command }))), "{command}");
        }
    }
    assert!(denied(hook(&p, Some("veriport:triager"), "Write", file("decisions/rulings.json"))));
    assert!(!denied(hook(&p, None, "Bash", serde_json::json!({ "command": "veriport finding list" }))));
}

#[test]
fn a_thin_checklist_does_not_meet_a_contract_that_sets_a_floor() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let p = project("thickness");
    let contract = fs::read_to_string(p.path("veriport/contract.yaml")).unwrap();
    assert!(contract.contains("min_cases: 0"), "模板契约应当带厚度下限一节");
    write(&p, "veriport/contract.yaml", &contract.replacen("min_cases: 0", "min_cases: 3", 1).replacen("lines: 0", "lines: 200", 1));
    write(
        &p,
        "tests/acceptance/cases/m1.yaml",
        "cases:\n  - id: one\n    milestone: M1\n    input: tests/fixtures/a\n    run: \"{bin} {input}\"\n    outputs:\n      - { path: stdout.txt, oracle: tests/oracle/a/stdout.txt }\n",
    );
    lock::approve(&p, "auto").unwrap();
    lock::seal(&p).unwrap();

    let summary = report::summarize(&p).unwrap();
    assert_eq!((summary.thickness.cases, summary.thickness.inputs, summary.thickness.checks), (1, 1, None));
    assert!(summary.blockers.iter().any(|b| b.contains("验收清单不够厚：验收用例 1，低于契约要求的 3")), "{:?}", summary.blockers);
    let text = report::render(&summary);
    assert!(text.contains("## 验收清单的厚度") && text.contains("每百行 0.5 个用例") && text.contains("| ≥ 3 |"), "{text}");
}

#[test]
fn guard_separates_roles() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let p = project("guard");
    let implementer = Some("veriport:implementer");
    let validator = Some("veriport:validator");

    // 实现 Agent：能写实现，不能碰验收标准，看不到留出数据。
    assert!(!denied(hook(&p, implementer, "Write", file("src/main.rs"))));
    assert!(denied(hook(&p, implementer, "Edit", file("tests/acceptance/m1.rs"))));
    assert!(denied(hook(&p, implementer, "Edit", file("specs/README.md"))));
    assert!(denied(hook(&p, implementer, "Read", file("holdout/reads.fq"))));
    assert!(denied(hook(&p, implementer, "Grep", serde_json::json!({ "pattern": "x" }))));
    assert!(!denied(hook(&p, implementer, "Grep", serde_json::json!({ "pattern": "x", "path": "src" }))));
    assert!(denied(hook(&p, implementer, "Bash", serde_json::json!({ "command": "zcat holdout/r.fq.gz" }))));
    assert!(!denied(hook(
        &p,
        implementer,
        "Bash",
        serde_json::json!({ "command": "grep holdout_concordance validation/metrics.json" })
    )));

    // 验证 Agent：反过来，能写验收检查、能读留出数据，不能改实现。
    assert!(denied(hook(&p, validator, "Write", file("src/lib.rs"))));
    assert!(!denied(hook(&p, validator, "Write", file("tests/acceptance/m2.rs"))));
    assert!(!denied(hook(&p, validator, "Read", file("holdout/reads.fq"))));

    // 参考结果谁都不能用编辑工具写。
    assert!(denied(hook(&p, validator, "Write", file("tests/oracle/m1/out.sam"))));

    // 主会话和未知的 Agent 都不能写实现或验收检查。
    assert!(denied(hook(&p, None, "Write", file("src/main.rs"))));
    assert!(denied(hook(&p, Some("general-purpose"), "Write", file("tests/acceptance/m1.rs"))));
    assert!(!denied(hook(&p, None, "Write", file("veriport/ledger.md"))));
    assert!(denied(hook(&p, None, "Bash", serde_json::json!({ "command": "veriport relock --by me" }))));

    // 评估方的命令和密钥不归任何 Agent 使用；度量结果不能用编辑工具写。
    let bash = |command: &str| hook(&p, None, "Bash", serde_json::json!({ "command": command }));
    assert!(denied(bash("veriport evaluate --evidence /tmp/mine < sub.tar")));
    assert!(denied(bash("veriport keygen")));
    assert!(denied(bash("veriport submit --remote /tmp/mine")));
    assert!(denied(bash("cat ~/.config/veriport/evaluator.key")));
    assert!(!denied(bash("veriport submit")));
    assert!(!denied(bash("veriport eval")));
    assert!(denied(hook(&p, validator, "Write", file("validation/attestations/x-signed.json"))));
    assert!(denied(hook(&p, validator, "Write", file("validation/metrics.json"))));
    assert!(denied(hook(&p, implementer, "Edit", file("vendor/veriport-trace/src/lib.rs"))));
    assert!(denied(hook(&p, None, "Edit", file("veriport/evaluator.yaml"))));
    assert!(denied(hook(&p, None, "Read", file("/Users/someone/.config/veriport/evaluator.key"))));

    // 契约在批准前可以改，批准后不行。
    let spec_writer = Some("veriport:spec-writer");
    assert!(!denied(hook(&p, spec_writer, "Edit", file("veriport/contract.yaml"))));
    lock::approve(&p, "auto").unwrap();
    assert!(denied(hook(&p, spec_writer, "Edit", file("veriport/contract.yaml"))));

    // 封存之前验证 Agent 能改自己写的用例，封存之后只能新增。
    write(&p, "tests/acceptance/cases/sealed.yaml", "cases: []\n");
    let sealed = || hook(&p, validator, "Edit", file("tests/acceptance/cases/sealed.yaml"));
    let shell = |command: &str| hook(&p, validator, "Bash", serde_json::json!({ "command": command }));
    assert!(!denied(sealed()) && !denied(shell("sed -i '' s/a/b/ tests/acceptance/cases/sealed.yaml")));
    lock::seal(&p).unwrap();
    match sealed() {
        Decision::Deny(reason) => assert!(reason.contains("validation/") && reason.contains("veriport raise"), "{reason}"),
        other => panic!("{other:?}"),
    }
    assert!(denied(shell("sed -i '' s/a/b/ tests/acceptance/cases/sealed.yaml")));
    assert!(!denied(hook(&p, validator, "Read", file("tests/acceptance/cases/sealed.yaml"))));
    assert!(!denied(hook(&p, validator, "Write", file("tests/acceptance/cases/next.yaml"))));
    assert!(!denied(hook(&p, validator, "Write", file("validation/sealed-fix.yaml"))));

    // 项目之外的文件不受影响。
    let outside: PathBuf = std::env::temp_dir().join("veriport-outside.rs");
    assert!(!denied(hook(&p, implementer, "Write", file(&outside.to_string_lossy()))));
}

#[test]
fn events_record_who_did_what() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let p = project("events");

    // hook 的判断带着写日志需要的上下文：哪个项目、哪个角色、想做什么。
    let report = inspect_hook(&HookInput {
        cwd: p.root.to_string_lossy().into_owned(),
        tool_name: "Read".to_string(),
        tool_input: file("holdout/reads.fq"),
        agent_type: Some("veriport:implementer".to_string()),
        agent_id: None,
        hook_event_name: Some("PreToolUse".to_string()),
    });
    assert!(denied(report.decision.clone()));
    assert_eq!((report.role.as_str(), report.what.as_str()), ("implementer", "Read holdout/reads.fq"));
    assert_eq!(report.root.as_deref(), Some(p.root.as_path()));

    events::record_as(&p, &report.role, "denied", format!("拦下：{}", report.what), "留出数据不可见", None);
    events::record_as(&p, "main", "delegate", "交给实现 Agent", "M1", None);
    let before = EvalBrief { layers: vec![(1, 1), (2, 2), (3, 3), (2, 3), (0, 0)], ..Default::default() };
    let after = EvalBrief { build_ok: true, layers: vec![(1, 1), (2, 2), (3, 3), (3, 3), (2, 4)], ..Default::default() };
    events::record_as(&p, "implementer", "eval", "本地评估", "", Some(after.clone()));

    let log = events::load(&p);
    assert_eq!(log.iter().map(|e| e.group()).collect::<Vec<_>>(), vec![Group::Denied, Group::Agent, Group::Eval]);
    assert_eq!(log[0].actor, "implementer");
    assert_eq!(log[0].clock().len(), 8);
    assert_eq!(log[2].eval.as_ref(), Some(&after));
    assert_eq!(after.changes_since(&before), vec!["变形 2 / 3 → 3 / 3".to_string(), "留出数据 0 / 0 → 2 / 4".to_string()]);

    // 日志不能用编辑工具改。
    assert!(denied(hook(&p, None, "Edit", file("veriport/events.jsonl"))));

    // 角色记号：hook 放行命令时留下，命令认领后即失效。没有记号就是终端。
    events::mark_actor(&p, "validator");
    assert!(p.path(events::ACTOR_MARK).exists());
    assert_eq!(events::current_actor(&p), "validator");
    assert!(!p.path(events::ACTOR_MARK).exists());
}

#[test]
fn a_local_evaluator_directory_is_off_limits_to_every_role() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let project = project("evaluator-dir");
    let base = project.root.parent().unwrap().join(format!("veriport-test-{}-eval side", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let base = base.canonicalize().unwrap();
    let home = base.join("homes/tool-rs");
    let remote = serde_json::to_string(&base.join("homes").join("{project}")).unwrap();
    write(&project, "veriport/evaluator.yaml", &format!("public_keys: []\nssh: \"\"\nremote: {remote}\n"));
    fs::create_dir_all(home.join("holdout/d1/oracle")).unwrap();
    fs::write(home.join("holdout/d1/oracle/stages.json"), "{}").unwrap();
    let oracle = home.join("holdout/d1/oracle/stages.json").to_string_lossy().into_owned();
    let file = |path: &str| serde_json::json!({ "file_path": path });
    let bash = |command: String| serde_json::json!({ "command": command });

    // 主会话和分类 Agent 都读不到评估方的参考结果，完整路径和 cd 之后的相对路径都拦。
    for agent in [None, Some("veriport:triager"), Some("veriport:validator"), Some("veriport:implementer")] {
        assert!(denied(hook(&project, agent, "Read", file(&oracle))));
        assert!(denied(hook(&project, agent, "Bash", bash(format!("cat \"{oracle}\"")))));
        assert!(denied(hook(&project, agent, "Bash", bash(format!("cd \"{}\"; ls -laR '{}/homes/tool-rs/'", base.parent().unwrap().display(), base.file_name().unwrap().to_string_lossy())))));
        assert!(denied(hook(&project, agent, "Grep", serde_json::json!({ "pattern": "load", "path": home.to_string_lossy() }))));
    }
    // 项目自己的文件和提交评估不受影响。
    assert!(!denied(hook(&project, None, "Read", file("veriport/evaluator.yaml"))));
    assert!(!denied(hook(&project, None, "Bash", bash("veriport submit && veriport status".to_string()))));
    assert!(!denied(hook(&project, Some("veriport:validator"), "Bash", bash("ls tests/fixtures".to_string()))));

    // 评估方在另一台机器上时，没有本机目录可拦。
    write(&project, "veriport/evaluator.yaml", "public_keys: []\nssh: \"eval@server\"\nremote: \"/srv/veriport/{project}\"\n");
    assert!(!denied(hook(&project, None, "Bash", bash("ls /srv/veriport".to_string()))));
}

#[test]
fn a_maintained_fast_tool_stops_at_the_first_gate() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    use veriport_core::worth::{self, Efficiency, Gate, Maintenance, Value, Worth};

    let p = project("worth");
    let assess = |maintenance, efficiency, alternatives: &[&str]| Worth {
        maintenance,
        maintenance_evidence: "上个月有发布".into(),
        efficiency,
        efficiency_evidence: "C 加 SIMD".into(),
        alternatives: alternatives.iter().map(|s| s.to_string()).collect(),
        note: String::new(),
        by: "画像".into(),
        at: String::new(),
    };

    // 没有出处的事实不收。
    let mut bare = assess(Maintenance::Active, Efficiency::High, &[]);
    bare.efficiency_evidence.clear();
    assert!(worth::set(&p, bare).is_err());

    // 在持续维护、性能已经很高：不建议重写，契约批准不了，报告的结论就是这一条。
    let recorded = worth::set(&p, assess(Maintenance::Active, Efficiency::High, &[])).unwrap();
    assert_eq!(recorded.value(), Value::Weak);
    assert!(matches!(worth::gate(&p).unwrap(), Gate::Hold));
    let refused = lock::approve(&p, "auto").unwrap_err().to_string();
    assert!(refused.contains("不建议重写"), "{refused}");
    let summary = report::summarize(&p).unwrap();
    assert_eq!(summary.verdict, Verdict::NotRecommended);
    let text = report::render(&summary);
    assert!(text.contains("不建议重写") && text.contains("veriport decide W"), "{text}");

    // Agent 不能替研究者决定继续，也不能自己改评估。
    let bash = |agent: Option<&str>, command: &str| hook(&p, agent, "Bash", serde_json::json!({ "command": command }));
    for agent in [None, Some("veriport:profiler"), Some("veriport:spec-writer"), Some("veriport:implementer")] {
        assert!(denied(bash(agent, "veriport decide W --decision proceed --by Xu")), "{agent:?}");
    }
    let set = "veriport worth set --maintenance abandoned --maintenance-evidence x --efficiency low --efficiency-evidence x";
    assert!(denied(bash(None, set)));
    assert!(denied(bash(Some("veriport:spec-writer"), set)));
    assert!(!denied(bash(Some("veriport:profiler"), set)));
    assert!(!denied(bash(None, "veriport worth")));
    assert!(denied(hook(&p, Some("veriport:profiler"), "Write", file("veriport/worth.json"))));

    // 研究者决定继续之后才放行；决定和判断都留在报告里。
    assert!(rulings::decide(&p, "W", "maybe", "Xu", "").is_err());
    rulings::decide(&p, "W", "proceed", "Xu", "要在没有 AVX 的机器上用").unwrap();
    assert!(matches!(worth::gate(&p).unwrap(), Gate::Proceed(_)));
    let summary = report::summarize(&p).unwrap();
    assert_eq!(summary.verdict, Verdict::NotApproved);
    assert!(report::render(&summary).contains("决定仍然重写"));

    // 研究者决定不做：结论改为“研究者决定不重写”，契约不再批准。
    rulings::decide(&p, "W", "stop", "Xu", "").unwrap();
    assert!(matches!(worth::gate(&p).unwrap(), Gate::Stopped(_)));
    assert!(lock::approve(&p, "auto").is_err());
    assert_eq!(report::summarize(&p).unwrap().verdict, Verdict::Declined);
}

#[test]
fn the_worth_assessment_is_locked_with_the_contract() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    use veriport_core::worth::{self, Efficiency, Gate, Maintenance, Value, Worth};

    let p = project("worth-lock");
    let slow = Worth {
        maintenance: Maintenance::Abandoned,
        maintenance_evidence: "仓库 2019 年后没有提交".into(),
        efficiency: Efficiency::Low,
        efficiency_evidence: "单线程 awk".into(),
        alternatives: Vec::new(),
        note: String::new(),
        by: "画像".into(),
        at: String::new(),
    };
    assert_eq!(worth::set(&p, slow.clone()).unwrap().value(), Value::Strong);
    assert!(matches!(worth::gate(&p).unwrap(), Gate::Go));
    lock::approve(&p, "auto").unwrap();

    // 批准之后评估不能再改；绕过命令直接改文件会被锁发现。
    assert!(worth::set(&p, slow).is_err());
    assert!(lock::check(&p).unwrap().intact());
    let path = p.path(worth::FILE);
    let text = fs::read_to_string(&path).unwrap().replace("abandoned", "active");
    fs::write(&path, text).unwrap();
    assert!(lock::check(&p).unwrap().modified.contains(&worth::FILE.to_string()));
}

#[test]
fn commands_issued_from_the_working_directory_are_checked_against_the_project_below_it() {
    // pi 的每条命令都从会话目录（工作目录）出发；项目在它下面一层。
    let work = std::env::temp_dir().join(format!("veriport-test-{}-nested", std::process::id()));
    let _ = fs::remove_dir_all(&work);
    for name in ["tool-rs", "tool-rs-shadow"] {
        fs::create_dir_all(work.join(name)).unwrap();
        template::init(&work.join(name), "rewrite tool in Rust").unwrap();
    }
    let from_work = |agent: Option<&str>, tool: &str, input: serde_json::Value| {
        inspect_hook(&HookInput {
            cwd: work.to_string_lossy().into_owned(),
            tool_name: tool.to_string(),
            tool_input: input,
            agent_type: agent.map(str::to_string),
            agent_id: None,
            hook_event_name: Some("PreToolUse".to_string()),
        })
    };
    let command = |text: &str| serde_json::json!({ "command": text });
    let ends_with = |report: &veriport_core::guard::HookReport, name: &str| report.root.as_ref().is_some_and(|root| root.ends_with(name));

    // 只有研究者能做的事，从工作目录发出来一样拦下，并记在那个项目名下。
    let report = from_work(None, "Bash", command("cd tool-rs && veriport decide W --decision proceed --by me"));
    assert!(denied(report.decision.clone()));
    assert!(ends_with(&report, "tool-rs"));
    let report = from_work(None, "Bash", command("veriport -C tool-rs-shadow relock --by me"));
    assert!(denied(report.decision.clone()));
    assert!(ends_with(&report, "tool-rs-shadow"));
    // 没点名时算在第一个项目名下；普通命令照常放行。
    let report = from_work(None, "Bash", command("veriport --version"));
    assert!(!denied(report.decision.clone()));
    assert!(ends_with(&report, "tool-rs"));
    // 调度角色也记进项目的事件日志。
    let report = from_work(None, "Agent", serde_json::json!({ "subagent_type": "veriport:profiler", "description": "Profile tool" }));
    assert!(ends_with(&report, "tool-rs"));
    // 工作目录下面没有项目时，和以前一样不属于任何项目。
    let empty = work.join("empty");
    fs::create_dir_all(&empty).unwrap();
    let report = inspect_hook(&HookInput {
        cwd: empty.to_string_lossy().into_owned(),
        tool_name: "Bash".to_string(),
        tool_input: command("veriport relock --by me"),
        agent_type: None,
        agent_id: None,
        hook_event_name: None,
    });
    assert!(report.root.is_none() && !denied(report.decision));
    for text in ["veriport hosted push", "veriport env configure hosted --scheduler example"] {
        let report = inspect_hook(&HookInput {
            cwd: empty.to_string_lossy().into_owned(),
            tool_name: "Bash".into(),
            tool_input: command(text),
            agent_type: None,
            agent_id: None,
            hook_event_name: None,
        });
        assert!(report.root.is_none() && denied(report.decision));
    }
}

/// 同一项检查在很多用例上没有通过，只算一件事；只差研究者裁决的单独列开。
#[test]
fn findings_about_the_same_check_are_grouped() {
    use veriport_core::lang::{with, Lang};
    let p = with(Lang::Zh, || {
        let root = std::env::temp_dir().join(format!("veriport-groups-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        veriport_core::template::init(&root, "重写 x").unwrap();
        Project::discover(&root).unwrap()
    });
    let add = |title: &str, class: Class, source: &str, milestone: &str| {
        let path = findings::create(&p, title, class).unwrap();
        let mut text = fs::read_to_string(&path).unwrap();
        for (key, value) in [("source", source), ("milestone", milestone)] {
            let line = format!("{key}: {}", serde_json::to_string(value).unwrap());
            let mut lines: Vec<String> = text.lines().filter(|old| !old.starts_with(&format!("{key}:"))).map(String::from).collect();
            lines.insert(1, line);
            text = lines.join("\n");
        }
        fs::write(path, text).unwrap();
    };
    add("case a", Class::Acceptable, "eval:a/property/各阶段记录数守恒", "M10");
    add("case b", Class::Acceptable, "eval:b/property/各阶段记录数守恒", "M2");
    add("case c", Class::Untriaged, "eval:c/differential/dump/out.txt", "M2");
    add("Cross-check q", Class::Untriaged, "crosscheck:q/candidate-wrong/a.txt+b.txt", "M2");
    add("Review of M2: 少了一段", Class::Bug, "review:M2/1", "M2");
    add("手写的", Class::Bug, "", "");

    let all = findings::load_all(&p).unwrap();
    let shape = || {
        let sections = findings::sections(&all);
        sections.iter().map(|section| (section.class, section.waiting, section.clusters.iter().map(|one| (one.what.clone(), one.preview(), one.milestones().join(" "))).collect::<Vec<_>>())).collect::<Vec<_>>()
    };
    let row = |what: &str, preview: &str, milestones: &str| (what.to_string(), preview.to_string(), milestones.to_string());
    let sorted = |mut rows: Vec<(String, String, String)>| { rows.sort(); rows };
    let zh: Vec<_> = with(Lang::Zh, shape).into_iter().map(|(class, waiting, rows)| (class, waiting, sorted(rows))).collect();
    assert_eq!(zh, vec![
        (Class::Bug, false, sorted(vec![row("M2 的审查意见", "少了一段", "M2"), row("单独的记录", "手写的", "")])),
        (Class::Untriaged, false, sorted(vec![row("差分 · dump/out.txt", "c", "M2"), row("交叉检验", "q（a.txt、b.txt）", "M2")])),
        (Class::Untriaged, true, vec![row("属性 · 各阶段记录数守恒", "a、b", "M2 M10")]),
    ]);
    assert_eq!(with(Lang::En, shape)[2].2, vec![row("property · record counts conserved across stages", "a, b", "M2 M10")]);
    fs::remove_dir_all(&p.root).unwrap();
}
