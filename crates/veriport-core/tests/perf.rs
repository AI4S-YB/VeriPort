//! 性能证据、参考软件自身的问题和建议的端到端检查。“实现”用 shell 脚本代替。

use std::fs;
use std::path::{Path, PathBuf};

use veriport_core::bench::{self, BenchResult, Options, Record};
use veriport_core::report::{self, Verdict};
use veriport_core::guard::Decision;
use veriport_core::{advice, attest, checks, lock, refissue, rulings, template, Project};

const GOOD: &str = "tr a-z A-Z < \"$1/in.txt\" > \"$2/out.txt\"\n";
/// 变“快”了，但只输出前五行。
const TRUNCATES: &str = "tr a-z A-Z < \"$1/in.txt\" | head -5 > \"$2/out.txt\"\n";
/// 结果正确，但慢，并且报告了各阶段的用时。
const SLOW: &str = "sleep 0.4\ntr a-z A-Z < \"$1/in.txt\" > \"$2/out.txt\"\nprintf '{\"stages\":[{\"name\":\"upper\",\"input\":30,\"output\":30,\"seconds\":0.36,\"dropped\":{}},{\"name\":\"write\",\"input\":30,\"output\":30,\"seconds\":0.04,\"dropped\":{}}]}' > \"$VERIPORT_TRACE\"\n";

const BENCHES: &str = r#"benches:
  - id: whole
    input: tests/fixtures/c1
    run: "sh {bin} {input} {out}"
    repeat: 2
    warmup: 0
    expect:
      - { path: out.txt }
    baselines:
      - name: 参考
        reference: true
        run: "tr a-z A-Z < {input}/in.txt > {out}/out.txt"
      - name: 另一个实现
        repeat: 1
        run: "tr a-z A-Z < {input}/in.txt > {out}/out.txt && cat {root}/veriport/contract.yaml > /dev/null"
"#;

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn project(name: &str, tool: &str) -> Project {
    let dir = std::env::temp_dir().join(format!("veriport-perf-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let root: PathBuf = fs::canonicalize(dir).unwrap().join("project");
    fs::create_dir_all(&root).unwrap();
    template::init(&root, "重写 upper").unwrap();
    let contract = fs::read_to_string(root.join("veriport/contract.yaml")).unwrap();
    write(&root, "veriport/contract.yaml", &contract.replacen("  name: \"\"", "  name: upper", 1));
    write(&root, "veriport/milestones.yaml", "milestones:\n  - id: M1\n    title: 转大写\n    oracle: 输出\n    acceptance: m1\n");
    let lines: String = (0..30).map(|n| format!("line {n} alpha\n")).collect();
    write(&root, "tests/fixtures/c1/in.txt", &lines);
    write(&root, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"\"\nunit: \"\"\nbin: src/tool.sh\n");
    write(&root, "benchmarks/benches/whole.yaml", BENCHES);
    write(&root, "src/tool.sh", tool);
    let project = Project::discover(&root).unwrap();
    lock::approve(&project, "auto").unwrap();
    lock::seal(&project).unwrap();
    project
}

fn run(project: &Project) -> Record {
    let mut seen: Vec<BenchResult> = Vec::new();
    let mut progress = |result: &BenchResult| seen.push(result.clone());
    let record = bench::run(Options {
        root: &project.root,
        only: &[],
        repeat: None,
        skip_baselines: false,
        keep_work: false,
        progress: &mut progress,
    })
    .unwrap();
    assert_eq!(seen.len(), record.benches.len());
    // 记录要隔一秒才有不同的文件名。
    std::thread::sleep(std::time::Duration::from_millis(1100));
    record
}

fn current(project: &Project) -> String {
    let sources = checks::load(&project.root).unwrap().candidate.sources;
    attest::candidate_hash(&project.root, &sources).unwrap()
}

#[test]
fn bench_measures_verifies_and_compares_with_the_previous_version() {
    // 这些断言核对的是中文输出；英文输出另有测试。
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let project = project("bench", GOOD);
    let record = run(&project);
    let whole = &record.benches[0];
    assert!(whole.candidate.ok(), "{}", whole.candidate.failed);
    assert_eq!(whole.candidate.runs, 2);
    assert_eq!(whole.verified, Some(true), "{}", whole.verify_detail);
    assert_eq!(whole.baselines.len(), 2);
    assert!(whole.reference().is_some());
    assert_eq!(whole.baselines[1].runs, 1);
    if cfg!(target_os = "macos") {
        assert!(whole.candidate.counters.ipc().is_some(), "macOS 上应当拿到指令数和周期数");
    }

    let evidence = bench::evidence(&project, &current(&project)).unwrap();
    assert!(!evidence.stale());
    assert!(evidence.changes.is_empty());

    // 改了代码：旧记录过期。
    write(&project.root, "src/tool.sh", SLOW);
    assert!(bench::evidence(&project, &current(&project)).unwrap().stale());

    // 重测：结果正确但慢了，各阶段用时被读出，并与上一版比较。
    let record = run(&project);
    let whole = &record.benches[0];
    assert_eq!(whole.verified, Some(true));
    assert_eq!(whole.candidate.stages.len(), 2);
    assert!(whole.candidate.seconds_min > 0.35);
    let evidence = bench::evidence(&project, &current(&project)).unwrap();
    assert!(!evidence.stale());
    assert_eq!(evidence.changes.len(), 1);
    assert!(evidence.changes[0].factor() > 2.0);
    let hints = bench::hints(Some(&evidence), &project.contract().unwrap(), None).join("\n");
    assert!(hints.contains("实现比 参考 慢"), "{hints}");
    assert!(hints.contains("阶段 upper 占各阶段用时之和的 90%"), "{hints}");
    assert!(hints.contains("比上一版代码慢了"), "{hints}");

    // “变快”是因为算错了：校验不通过，用时不采信。
    write(&project.root, "src/tool.sh", TRUNCATES);
    let record = run(&project);
    assert_eq!(record.benches[0].verified, Some(false));
    let evidence = bench::evidence(&project, &current(&project)).unwrap();
    let hints = bench::hints(Some(&evidence), &project.contract().unwrap(), None).join("\n");
    assert!(hints.contains("输出校验没有通过"), "{hints}");
    assert!(!hints.contains("实现比 参考 慢"), "{hints}");

    let text = report::render(&report::summarize(&project).unwrap());
    assert!(text.contains("## 性能证据"));
    assert!(text.contains("**输出校验未通过**"), "{text}");
}

#[test]
fn reference_issues_and_advice_reach_the_report_without_changing_the_verdict() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let project = project("issues", GOOD);
    let before = report::summarize(&project).unwrap();
    assert!(before.reference_issues.is_empty());
    assert!(report::render(&before).contains("## 参考软件自身的问题（0）"));

    // 证据和影响缺一不可。
    let incomplete = refissue::New {
        title: "非 ASCII 字母不转换",
        kind: "bug",
        evidence: "",
        impact: "含重音字母的输入",
        affects_results: "yes",
        handling: "reproduced",
        related: "",
        found_by: "分类",
    };
    assert!(refissue::create(&project, &incomplete).is_err());
    let path = refissue::create(&project, &refissue::New { evidence: "tests/fixtures/c1/in.txt", ..incomplete }).unwrap();
    advice::create(
        &project,
        &advice::New {
            title: "按 Unicode 转大写",
            kind: "correctness",
            changes_results: "yes",
            basis: "R0001",
            gain: "",
            cost: "",
            by: "分类",
        },
    )
    .unwrap();

    let after = report::summarize(&project).unwrap();
    assert_eq!(after.verdict, before.verdict);
    assert_ne!(after.verdict, Verdict::Tampered);
    assert_eq!((after.reference_issues.len(), after.reference_issues_pending()), (1, 1));
    let text = report::render(&after);
    assert!(text.contains("| 参考软件自身的问题 | 1 条，待研究者决定 1 条 |"), "{text}");
    assert!(text.contains("**其中有 1 条参考软件自身的问题等研究者决定。**"));
    assert!(text.contains("### 会改变结果，需要研究者决定（1）"));

    // 写在文件里的决定不算数，带上名字也一样。
    let record = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{}decision: fix\ndecided_by: \"Xu\"\n---{}", &record[..record.rfind("\n---").unwrap() + 1], &record[record.rfind("\n---").unwrap() + 4..])).unwrap();
    let forged = report::summarize(&project).unwrap();
    assert_eq!(forged.reference_issues_pending(), 1);
    assert!(report::render(&forged).contains("记录不合规"));
    fs::write(&path, &record).unwrap();

    // 只认 veriport decide 记下的；它要研究者的名字，并且 Agent 不能运行。
    assert!(rulings::decide(&project, "R0001", "keep", "auto", "").is_err());
    assert!(rulings::decide(&project, "R0001", "accept", "Xu", "").is_err());
    rulings::decide(&project, "R0001", "keep", "Xu", "先保持一致").unwrap();
    rulings::decide(&project, "A0001", "decline", "Xu", "").unwrap();
    let signed = report::summarize(&project).unwrap();
    assert_eq!(signed.reference_issues_pending(), 0);
    assert!(!signed.advice[0].open());
    let text = report::render(&signed);
    assert!(text.contains("保持与参考软件一致（Xu）"), "{text}");
    assert!(text.contains("不采纳（Xu）"), "{text}");

    let guard = project.guard().unwrap();
    for role in ["main", "triager", "perf", "implementer"] {
        let decision = guard.decide_bash(true, role, "veriport decide R0001 --decision fix --by Xu");
        assert!(matches!(decision, Decision::Deny(_)), "{role} 不应能运行 decide");
        let write = guard.decide(true, role, veriport_core::guard::Op::Write, rulings::RULINGS);
        assert!(matches!(write, Decision::Deny(_)), "{role} 不应能改写决定记录");
    }
}
