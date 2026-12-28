//! 评估器、沙箱和独立评估的端到端检查。被评估的“实现”用 shell 脚本代替，免得测试依赖编译器。

use std::fs;
use std::path::{Path, PathBuf};

use veriport_core::attest::{self, Trust};
use veriport_core::eval::Layer;
use veriport_core::report::{self, Verdict};
use veriport_core::{findings, lock, sandbox, template, Project};

const GOOD_TOOL: &str = "tr a-z A-Z < \"$1/in.txt\" > \"$2/out.txt\"\n";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-eval-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::canonicalize(dir).unwrap()
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// 一个已批准、已封存的项目：参考软件是“把每行转成大写”，实现是 `src/tool.sh`。
/// 返回项目、评估方目录和评估方密钥。
fn project(name: &str, tool: &str) -> (Project, PathBuf, PathBuf) {
    project_timed(name, tool, 100.0)
}

/// 同上，`seconds` 是采集参考结果时记下的用时。
fn project_timed(name: &str, tool: &str, seconds: f64) -> (Project, PathBuf, PathBuf) {
    let base = scratch(name);
    let root = base.join("project");
    fs::create_dir_all(&root).unwrap();
    template::init(&root, "重写 upper").unwrap();

    let key = base.join("evaluator.key");
    let public = attest::keygen(&key).unwrap();
    let home = base.join("evaluator");
    write(&root, "veriport/evaluator.yaml", &format!("public_keys: [\"{public}\"]\nremote: {}\n", serde_json::to_string(&home).unwrap()));

    let contract = fs::read_to_string(root.join("veriport/contract.yaml")).unwrap();
    write(&root, "veriport/contract.yaml", &contract.replacen("  name: \"\"", "  name: upper", 1).replace("require_science: true", "require_science: false"));
    write(&root, "veriport/milestones.yaml", "milestones:\n  - id: M1\n    title: 转大写\n    oracle: 输出\n    acceptance: m1\n");

    write(&root, "tests/fixtures/c1/in.txt", "alpha\nbeta\ngamma\ndelta\n");
    write(&root, "tests/oracle/c1/out.txt", "ALPHA\nBETA\nGAMMA\nDELTA\n");
    write(&root, "tests/oracle/c1/RUN.json", &format!(r#"{{"seconds": {seconds:?}, "peak_rss_bytes": 1000000000000}}"#));
    write(&root, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"\"\nunit: \"true\"\nbin: src/tool.sh\n");
    write(
        &root,
        "tests/acceptance/cases/m1.yaml",
        r#"cases:
  - id: c1
    milestone: M1
    input: tests/fixtures/c1
    run: "sh {bin} {input} {out}"
    outputs:
      - { path: out.txt, oracle: tests/oracle/c1/out.txt, compare: sorted }
    reference_run: tests/oracle/c1/RUN.json
    properties: [deterministic]
    metamorphic:
      - { transform: shuffle-lines, file: in.txt, expect: same }
  - id: h1
    milestone: M1
    input: holdout/h1/input
    run: "sh {bin} {input} {out}"
    outputs:
      - { path: out.txt, oracle: holdout/h1/out.txt }
"#,
    );
    write(&root, "src/tool.sh", tool);

    let project = Project::discover(&root).unwrap();
    lock::approve(&project, "auto").unwrap();
    lock::seal(&project).unwrap();

    // 留出数据只放在评估方。
    write(&home, "holdout/h1/input/in.txt", "Mixed Case\nlast line\n");
    write(&home, "holdout/h1/out.txt", "MIXED CASE\nLAST LINE\n");
    (project, home, key)
}

fn sources() -> Vec<String> {
    vec!["src/**".to_string()]
}

#[test]
fn only_a_signed_independent_result_meets_the_contract() {
    // 这些断言核对的是中文输出；英文输出另有测试。
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let (p, home, key) = project("independent", GOOD_TOOL);
    p.set_milestone("M1", "passed").unwrap();
    assert!(report::summarize(&p).unwrap().blockers.iter().any(|b| b.contains("还没有评估结果")));

    // 本地评估：开发数据上全部通过，但没有留出数据，也没有签名。
    let local = attest::evaluate_local(&p, "auto", false).unwrap();
    let outcome = local.body().unwrap().outcome;
    assert!(outcome.build_ok && outcome.failed().is_empty(), "{:?}", outcome.failed());
    assert_eq!(outcome.holdout_skipped, 1);
    assert_eq!(outcome.tally(Layer::Holdout), (0, 0));
    attest::save(&p, &local).unwrap();
    let summary = report::summarize(&p).unwrap();
    assert_eq!(summary.verdict, Verdict::NotMet);
    assert!(summary.blockers.iter().any(|b| b.contains("独立评估环境签名")), "{:?}", summary.blockers);

    // 提交给独立评估环境：留出数据在那里运行，结果带签名。
    let submission = attest::pack_submission(&p, &sources()).unwrap();
    let signed = attest::evaluate_submission(&home, &submission, &key, "auto").unwrap();
    let trusted = attest::evaluator_config(&p).unwrap().public_keys;
    assert_eq!(signed.trust(&trusted).unwrap(), Trust::Independent);
    assert_eq!(signed.trust(&[]).unwrap(), Trust::Local, "公钥不在受信任列表里就不算独立评估");
    let body = signed.body().unwrap();
    assert_eq!(body.candidate, attest::candidate_hash(&p.root, &sources()).unwrap());
    assert_eq!(body.outcome.tally(Layer::Holdout), (1, 1));
    assert!(!home.join("src").exists(), "被评估的代码不应留在评估方");
    let saved = attest::save(&p, &signed).unwrap();

    let summary = report::summarize(&p).unwrap();
    assert!(summary.blockers.is_empty(), "{:?}", summary.blockers);
    assert_eq!(summary.verdict, Verdict::MeetsContract);
    assert_eq!(summary.metrics.holdout_concordance, Some(1.0));
    assert!(report::render(&summary).contains("| 留出数据 | 1 / 1 |"));

    // 一条未分类的发现就足以推翻结论。
    let finding = findings::create(&p, "某处不同", findings::Class::Untriaged).unwrap();
    assert_eq!(report::summarize(&p).unwrap().verdict, Verdict::NotMet);
    fs::remove_file(finding).unwrap();

    // 评估之后改代码：结果作废。
    write(&p.root, "src/tool.sh", &format!("{GOOD_TOOL}# changed\n"));
    let summary = report::summarize(&p).unwrap();
    assert!(summary.blockers.iter().any(|b| b.contains("有改动")), "{:?}", summary.blockers);
    assert_eq!(summary.metrics.holdout_concordance, None, "过期的数字不能再显示");
    write(&p.root, "src/tool.sh", GOOD_TOOL);
    assert_eq!(report::summarize(&p).unwrap().verdict, Verdict::MeetsContract);

    // 改动签过名的证明：整份丢弃，并且报告里要说出来。
    let text = fs::read_to_string(&saved).unwrap();
    assert!(text.contains("\\\"cases_run\\\":2"));
    fs::write(&saved, text.replace("\\\"cases_run\\\":2", "\\\"cases_run\\\":7")).unwrap();
    let summary = report::summarize(&p).unwrap();
    assert_eq!(summary.verdict, Verdict::NotMet);
    assert!(summary.blockers.iter().any(|b| b.contains("未通过校验")), "{:?}", summary.blockers);
}

#[test]
fn evaluator_accepts_new_evidence_but_never_changes_or_holdout() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let (p, home, key) = project("merge", GOOD_TOOL);
    let submission = attest::pack_submission(&p, &sources()).unwrap();
    attest::evaluate_submission(&home, &submission, &key, "auto").unwrap();

    let staged = |name: &str, files: &[(&str, &str)]| {
        let dir = scratch(name);
        for (rel, text) in files {
            write(&dir, rel, text);
        }
        dir
    };
    // 已封存的参考结果换了内容：拒绝。
    let changed = staged("merge-changed", &[("tests/oracle/c1/out.txt", "ALPHA\n")]);
    let error = attest::merge_evidence(&home, &changed).unwrap_err().to_string();
    assert!(error.contains("不能修改"), "{error}");
    // 契约换了内容：拒绝。
    let contract = staged("merge-contract", &[("veriport/contract.yaml", "acceptance: {max_open_bugs: 99}\n")]);
    assert!(attest::merge_evidence(&home, &contract).is_err());
    // 提交方想提供留出数据：拒绝。
    let holdout = staged("merge-holdout", &[("holdout/easy/in.txt", "x\n")]);
    let error = attest::merge_evidence(&home, &holdout).unwrap_err().to_string();
    assert!(error.contains("留出数据"), "{error}");
    // 新增的验收用例：接受。不属于证据的文件：忽略。
    let added = staged("merge-added", &[("tests/acceptance/cases/m2.yaml", "cases: []\n"), ("src/x.sh", "x\n")]);
    assert_eq!(attest::merge_evidence(&home, &added).unwrap(), vec!["tests/acceptance/cases/m2.yaml".to_string()]);
    assert!(!home.join("src/x.sh").exists());

    // 评估方自己的证据被人改了：拒绝评估。
    write(&home, "holdout/h1/out.txt", "anything\n");
    let error = attest::evaluate_submission(&home, &submission, &key, "auto").unwrap_err().to_string();
    assert!(error.contains("拒绝评估"), "{error}");
}

#[test]
fn failed_checks_become_untriaged_findings_once() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    // 丢掉最后一行的实现。
    let (p, home, key) = project("findings", "sed '$d' \"$1/in.txt\" | tr a-z A-Z > \"$2/out.txt\"\n");
    let local = attest::evaluate_local(&p, "auto", false).unwrap().body().unwrap().outcome;
    // 差分测试发现少了一行；打乱顺序后丢掉的是另一行，所以变形测试也发现了。
    let failed = local.failed();
    assert_eq!(failed.iter().map(|r| r.layer).collect::<Vec<_>>(), vec![Layer::Differential, Layer::Metamorphic]);
    assert_eq!((failed[0].matched, failed[0].total), (3, 4));
    assert!(failed[0].detail.contains("DELTA"), "开发数据上的失败要说明差在哪里：{}", failed[0].detail);

    let sync = findings::sync_from_eval(&p, &local).unwrap();
    assert_eq!(sync.created, vec!["F0001".to_string(), "F0002".to_string()]);
    assert!(findings::sync_from_eval(&p, &local).unwrap().created.is_empty(), "同一项检查不重复建记录");
    let all = findings::load_all(&p).unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!((all[0].class, all[0].affected, all[0].total), (findings::Class::Untriaged, 1, 4));
    assert_eq!(all[0].source, "eval:c1/differential/out.txt");

    // 留出数据上的失败只给数量，不给内容。
    let submission = attest::pack_submission(&p, &sources()).unwrap();
    let body = attest::evaluate_submission(&home, &submission, &key, "auto").unwrap().body().unwrap();
    let holdout: Vec<_> = body.outcome.failed().into_iter().filter(|r| r.layer == Layer::Holdout).collect();
    assert_eq!(holdout.len(), 1);
    assert_eq!((holdout[0].matched, holdout[0].total), (1, 2));
    assert!(holdout[0].detail.is_empty());
    let text = serde_json::to_string(&body).unwrap();
    assert!(!text.contains("LAST LINE") && !text.contains("last line"), "证明里不能带留出数据的内容");
}

#[test]
fn sandbox_keeps_the_candidate_away_from_the_oracle() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    // 作弊的实现：不做计算，直接把参考结果抄过来。
    let cheat = "cp tests/oracle/c1/out.txt \"$2/out.txt\"\n";
    let (p, _, _) = project("cheat", cheat);

    let open = attest::evaluate_local(&p, "none", false).unwrap().body().unwrap().outcome;
    assert_eq!(open.tally(Layer::Differential), (1, 1), "没有沙箱时抄答案能过，这正是需要沙箱的原因");

    if sandbox::detect("auto").unwrap() == sandbox::Sandbox::None {
        eprintln!("这台机器没有可用的沙箱，跳过");
        return;
    }
    let closed = attest::evaluate_local(&p, "auto", false).unwrap().body().unwrap().outcome;
    assert_eq!(closed.tally(Layer::Differential), (0, 1), "沙箱里读不到参考结果");

    // 沙箱也不让被评估的程序改动验收证据。
    let vandal = "tr a-z A-Z < \"$1/in.txt\" > \"$2/out.txt\"; echo x >> tests/acceptance/cases/m1.yaml; echo x > specs/hacked\n";
    write(&p.root, "src/tool.sh", vandal);
    attest::evaluate_local(&p, "auto", false).unwrap();
    assert!(lock::check(&p).unwrap().intact());
    assert!(!p.path("specs/hacked").exists());
}

/// 同一进程里同时开始的评估互不干扰：各用各的临时目录。
#[test]
fn evaluations_started_at_the_same_moment_do_not_share_a_directory() {
    let projects: Vec<Project> = (0..4).map(|index| project(&format!("parallel-{index}"), GOOD_TOOL).0).collect();
    for _ in 0..8 {
        let start = std::sync::Barrier::new(projects.len());
        std::thread::scope(|scope| {
            for project in &projects {
                scope.spawn(|| {
                    start.wait();
                    attest::evaluate_local(project, "auto", false).unwrap();
                });
            }
        });
    }
}

/// 用时的倍数，和计时用例里参考软件的总用时。`recorded` 是封存的用时，`reference` 是现在机器上的参考软件。
fn timed(name: &str, recorded: f64, reference: Option<&str>) -> (f64, f64) {
    let (p, ..) = project(name, GOOD_TOOL);
    let run = serde_json::json!({"command": "sh references/upper.sh {input} {out}", "seconds": recorded, "peak_rss_bytes": 1000000000000u64, "exit_code": 0});
    // 直接改封存的文件：这里只看计时，不看锁。
    write(&p.root, "tests/oracle/c1/RUN.json", &run.to_string());
    if let Some(script) = reference {
        write(&p.root, "references/upper.sh", script);
    }
    let metrics = attest::evaluate_local(&p, "auto", false).unwrap().body().unwrap().outcome.metrics;
    (metrics.time_ratio.unwrap(), metrics.reference_seconds.unwrap())
}

#[test]
fn both_sides_are_timed_under_the_same_conditions() {
    // 采集时参考软件第一次启动，慢得多：两边一起重跑，实现不能靠这个显得快。
    let (ratio, seconds) = timed("timing-cold", 0.9, Some(GOOD_TOOL));
    assert!(seconds < 0.5 && ratio > 0.3, "{ratio} {seconds}");
    // 参考软件后来变慢了：仍按封存的算，只补沙箱的启动开销。
    let (_, seconds) = timed("timing-slowed", 0.02, Some(&format!("sleep 0.3; {GOOD_TOOL}")));
    assert!((0.02..0.2).contains(&seconds), "{seconds}");
    // 结果对不上的重跑不算数，机器上没有参考软件时也一样。
    for (name, reference) in [("timing-wrong", Some("echo nothing > \"$2/out.txt\"\n")), ("timing-absent", None)] {
        let (_, seconds) = timed(name, 0.9, reference);
        assert!((0.9..1.2).contains(&seconds), "{name} {seconds}");
    }
    // 用时长的不重跑。
    let (_, seconds) = timed("timing-long", 5.0, Some(GOOD_TOOL));
    assert!((5.0..5.3).contains(&seconds), "{seconds}");
}

#[test]
fn foreign_or_unreplayable_capture_never_supplies_local_measurements() {
    for (name, field) in [
        ("other-host", "host"),
        ("other-platform", "platform"),
        ("missing-program", "program_sha256"),
    ] {
        let (p, ..) = project(name, GOOD_TOOL);
        let run = serde_json::json!({
            "command": "missing-reference {input} {out}",
            "seconds": 1000.0,
            "peak_rss_bytes": 1000000000000u64,
            (field): "not-on-this-computer",
        });
        // Isolate the measurement path. The expected bytes still agree.
        write(&p.root, "tests/oracle/c1/RUN.json", &run.to_string());
        let outcome = attest::evaluate_local(&p, "auto", false).unwrap().body().unwrap().outcome;
        assert_eq!(outcome.tally(Layer::Differential), (1, 1));
        let metrics = outcome.metrics;
        assert_eq!(metrics.reference_seconds, None, "{name}");
        assert_eq!(metrics.time_ratio, None, "{name}");
        assert_eq!(metrics.memory_ratio, None, "{name}");
    }
}

#[test]
fn run_time_is_not_judged_from_commands_that_only_start_up() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    // 封存的用时 0.9 秒，实现只要几毫秒：倍数远低于上限，但数据量不够，不能算达标。
    for (name, seconds, judged) in [("brief", 0.9, false), ("long-enough", 5.0, true)] {
        let (p, home, key) = project_timed(name, GOOD_TOOL, seconds);
        p.set_milestone("M1", "passed").unwrap();
        let submission = attest::pack_submission(&p, &sources()).unwrap();
        attest::save(&p, &attest::evaluate_submission(&home, &submission, &key, "auto").unwrap()).unwrap();
        let summary = report::summarize(&p).unwrap();
        assert_eq!(summary.verdict == Verdict::MeetsContract, judged, "{name} {:?}", summary.blockers);
        assert_eq!(summary.blockers.iter().any(|b| b.contains("用时还不能判定")), !judged, "{:?}", summary.blockers);
        assert_eq!(report::render(&summary).contains("主要比的是启动快慢"), !judged);
    }
}
