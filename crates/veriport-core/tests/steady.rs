//! 参考软件自己都复现不了的输出不让封存；研究者接受的差异不算失败，但变严重了要重新算。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use veriport_core::eval::{self, EvalOutcome};
use veriport_core::findings::{self, Class, Status};
use veriport_core::lang::{set_for_thread, Lang};
use veriport_core::{accepted, attest, lock, report, rulings, steady, template, Project};

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// 实现把输入的每一行原样写出，前三行之外的由各个测试自己改。
fn project(name: &str) -> Project {
    set_for_thread(Lang::En);
    let base = std::env::temp_dir().join(format!("veriport-steady-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let root: PathBuf = base.join("project");
    fs::create_dir_all(&root).unwrap();
    template::init(&root, "port it").unwrap();
    let contract = fs::read_to_string(root.join("veriport/contract.yaml")).unwrap();
    write(&root, "veriport/contract.yaml", &contract.replacen("  name: \"\"", "  name: ref", 1));
    write(&root, "veriport/milestones.yaml", "milestones:\n  - id: M1\n    title: one\n");
    write(&root, "tests/fixtures/c1/in.txt", "a\nb\nc\nd\n");
    write(&root, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"\"\nunit: \"true\"\nbin: src/tool.sh\n");
    write(&root, "src/tool.sh", "cat \"$1/in.txt\" > \"$2/out.txt\"\n");
    let project = Project::discover(&root).unwrap();
    lock::approve(&project, "auto").unwrap();
    project
}

fn case(project: &Project, id: &str, output: &str) {
    write(
        &project.root,
        &format!("tests/acceptance/cases/{id}.yaml"),
        &format!("cases:\n  - id: {id}\n    milestone: M1\n    input: tests/fixtures/c1\n    run: \"sh {{bin}} {{input}} {{out}}\"\n    outputs: [{output}]\n"),
    );
}

fn capture(project: &Project, out: &str, command: &str, once: bool) -> eval::ReferenceRun {
    eval::capture(&project.root, "tests/fixtures/c1", out, command, 0, once).unwrap()
}

fn evaluate(project: &Project) -> EvalOutcome {
    let attestation = attest::evaluate_local(project, "none", false).unwrap();
    attest::save(project, &attestation).unwrap();
    let outcome = attestation.body().unwrap().outcome;
    findings::sync_from_eval(project, &outcome).unwrap();
    outcome
}

#[test]
fn output_the_reference_does_not_reproduce_cannot_be_sealed() {
    let p = project("seal");
    // 进程号每次不同；输出目录的路径也写出来，两次应当一样。
    let run = capture(&p, "tests/oracle/c1", "sh -c 'echo \"@pid $$\"; echo {out}; cat {input}/in.txt' > {out}/out.txt", false);
    assert_eq!((run.runs, run.varies), (2, vec!["out.txt".to_string()]));
    let first = fs::read_to_string(p.path("tests/oracle/c1/out.txt")).unwrap();
    let again = fs::read_to_string(p.path("tests/oracle/c1/_again/out.txt")).unwrap();
    assert_ne!(first.lines().next(), again.lines().next());
    assert_eq!(first.lines().skip(1).collect::<Vec<_>>(), again.lines().skip(1).collect::<Vec<_>>());
    assert!(fs::read_dir(p.path("tests/oracle")).unwrap().flatten().all(|entry| !entry.file_name().to_string_lossy().contains(".first-")));

    case(&p, "c1", "{ path: out.txt, oracle: tests/oracle/c1/out.txt }");
    let error = format!("{:#}", steady::seal(&p).unwrap_err());
    assert!(error.contains("c1 · tests/oracle/c1/out.txt") && error.contains("ignore_prefixes"), "{error}");
    assert_eq!(lock::check(&p).unwrap().sealed, 0, "拒绝时什么都不封存");

    // 改成比较稳定的部分就可以封存。
    case(&p, "c1", "{ path: out.txt, oracle: tests/oracle/c1/out.txt, ignore_prefixes: [\"@pid\"] }");
    let (added, survey) = steady::seal(&p).unwrap();
    assert!(added.contains(&"tests/oracle/c1/_again/out.txt".to_string()) && survey.once.is_empty());

    // 已经封存的用例改不了，不能因为它挡住后面的封存。
    capture(&p, "tests/oracle/c2", "cat {input}/in.txt > {out}/out.txt", true);
    case(&p, "c2", "{ path: out.txt, oracle: tests/oracle/c2/out.txt }");
    assert_eq!(steady::seal(&p).unwrap().1.once, ["c2"], "只运行过一次的要提示");
}

#[test]
fn a_reference_that_fails_the_second_time_leaves_nothing_behind() {
    let p = project("second");
    let command = "sh -c 'test ! -e {input}/../seen && touch {input}/../seen'";
    assert!(eval::capture(&p.root, "tests/fixtures/c1", "tests/oracle/c1", command, 0, false).is_err());
    assert_eq!(fs::read_dir(p.path("tests/oracle")).unwrap().flatten().filter(|e| e.path().is_dir()).count(), 0);
}

#[test]
fn an_accepted_difference_is_listed_but_not_a_failure_until_it_grows() {
    let p = project("accepted");
    capture(&p, "tests/oracle/c1", "sed s/a/0x1/ {input}/in.txt > {out}/out.txt", false);
    case(&p, "c1", "{ path: out.txt, oracle: tests/oracle/c1/out.txt }");
    steady::seal(&p).unwrap();
    let blocked = |p: &Project| report::summarize(p).unwrap().blockers.iter().any(|text| text.starts_with("Checks failed"));

    let outcome = evaluate(&p);
    assert_eq!(outcome.failed().len(), 1);
    let all = findings::load_all(&p).unwrap();
    let id = all[0].id.clone();
    assert!(all.len() == 1 && blocked(&p));

    // Agent 自己写“可接受”不算数。
    let text = fs::read_to_string(&all[0].path).unwrap();
    fs::write(&all[0].path, text.replacen("class: untriaged", "class: acceptable", 1).replacen("status: open", "status: accepted", 1)).unwrap();
    assert!(accepted::load(&p).unwrap().is_empty() && blocked(&p));
    fs::write(&all[0].path, &text).unwrap();

    rulings::decide(&p, &id, "acceptable", "Researcher", "an address").unwrap();
    let finding = &findings::load_all(&p).unwrap()[0];
    assert_eq!((finding.declared, finding.class), (Class::Untriaged, Class::Acceptable), "研究者裁决了就算，不用等 Agent 改文件");
    let judged = accepted::load(&p).unwrap().judge(&outcome);
    assert_eq!((judged.failed.len(), judged.accepted.len()), (0, 1));
    assert!(!blocked(&p));
    let text = report::render(&report::summarize(&p).unwrap());
    assert!(text.contains("Differences the researcher accepted (1)") && text.contains("an address"), "{text}");

    // 标成已接受之后再评估，不会反复新建发现。
    let marked = fs::read_to_string(&finding.path).unwrap().replacen("status: open", "status: accepted", 1);
    fs::write(&finding.path, marked).unwrap();
    assert_eq!(finding.status, Status::Open);
    std::thread::sleep(Duration::from_millis(1100));
    evaluate(&p);
    assert_eq!(findings::load_all(&p).unwrap().len(), 1);

    // 差异比接受时大了：重新算失败，并有新的记录，而且只有一条。
    write(&p.root, "src/tool.sh", "sed s/b/x/ \"$1/in.txt\" > \"$2/out.txt\"\n");
    for _ in 0..2 {
        let worse = evaluate(&p);
        let judged = accepted::load(&p).unwrap().judge(&worse);
        assert_eq!((judged.failed.len(), judged.accepted.len()), (1, 0));
    }
    assert!(blocked(&p));
    let all = findings::load_all(&p).unwrap();
    assert_eq!(all.len(), 2);

    // 后来的裁决说了算。
    rulings::decide(&p, &all[1].id, "bug", "Researcher", "").unwrap();
    assert!(accepted::load(&p).unwrap().is_empty());
}

/// 参考结果夹在输入目录里：新用例不让封存；以前封存的，评估时不交给被测程序。
#[test]
fn reference_results_are_never_handed_over_with_the_input() {
    let p = project("answers");
    write(&p.root, "tests/fixtures/c1/sub/more.txt", "kept\n");
    capture(&p, "tests/fixtures/c1/sub/oracle", "sh -c 'cat {input}/in.txt > {out}/out.txt; echo other > {out}/other.txt'", false);
    write(
        &p.root,
        "tests/acceptance/cases/c1.yaml",
        "cases:\n  - id: c1\n    milestone: M1\n    input: ./tests/fixtures/c1/\n    run: \"sh {bin} {input} {out}\"\n    outputs: [{ path: out.txt, oracle: tests/fixtures/c1/sub/oracle/out.txt, compare: sorted }]\n    metamorphic: [{ transform: shuffle-lines, file: in.txt }]\n",
    );
    // 另一个用例共用同一份输入，它自己的清单没有提到那个参考结果。
    case(&p, "c2", "{ path: out.txt, oracle: tests/oracle/c2/out.txt }");
    capture(&p, "tests/oracle/c2", "cat {input}/in.txt > {out}/out.txt", false);
    let error = format!("{:#}", steady::seal(&p).unwrap_err());
    assert!(error.contains(": c1\n") && error.contains("holdout/oracle/"), "{error}");
    assert_eq!(lock::check(&p).unwrap().sealed, 0);

    lock::seal(&p).unwrap();
    // 作弊的实现：找得到答案就抄；输入里别的文件照样要在。
    write(&p.root, "src/tool.sh", "test -f \"$1/sub/more.txt\" || exit 9\nfind \"$1\" -name out.txt -o -name other.txt -o -name RUN.json | grep . > \"$2/out.txt\" && exit 0\ncat \"$1/in.txt\" > \"$2/out.txt\"\n");
    let outcome = attest::evaluate_local(&p, "none", false).unwrap().body().unwrap().outcome;
    assert!(outcome.cases_run == 2 && outcome.failed().is_empty(), "{:#?}", outcome.failed());
    assert!(p.path("tests/fixtures/c1/sub/oracle/out.txt").is_file(), "证据本身不动");
}

/// 变形关系要先在参考软件上成立：不成立的、没法试的都不封存。参考软件是脚本也一样。
#[test]
fn a_relation_the_reference_does_not_satisfy_is_not_sealed() {
    let p = project("relations");
    write(&p.root, "tests/fixtures/plain/in.txt", "alpha\nbeta\ngamma\n");
    write(&p.root, "references/upstream/tool.sh", "grep -q alpha \"$1\" || exit 2\nsort \"$1\"\n");
    let command = "sh references/upstream/tool.sh {input}/in.txt | cat > {out}/out.txt; sh references/upstream/tool.sh {input}/in.txt > /dev/null";
    let capture = |out: &str, command: &str| eval::capture(&p.root, "tests/fixtures/plain", out, command, 0, false).unwrap();
    capture("tests/oracle/plain", command);
    let path = "tests/acceptance/cases/plain.yaml";
    let declare = |oracle: &str, run: &str, transform: &str| {
        write(
            &p.root,
            path,
            &format!("cases:\n  - id: plain\n    milestone: M1\n    input: tests/fixtures/plain\n    run: \"sh {{bin}} {{input}} {{out}}\"\n    outputs: [{{ path: out.txt, oracle: {oracle}/out.txt }}]\n{run}    metamorphic: [{{ transform: {transform}, file: in.txt }}]\n"),
        );
        eval::validation::inspect(&p, &[path.to_string()]).unwrap()
    };
    let run = |oracle: &str| format!("    reference_run: {oracle}/RUN.json\n");

    // 参考软件不读 gzip，移植版也不该被要求读。
    let audit = declare("tests/oracle/plain", &run("tests/oracle/plain"), "gzip-multimember");
    assert!(audit.conflicts.len() == 1 && audit.conflicts[0].contains("plain/metamorphic/"), "{audit:?}");
    assert!(steady::seal(&p).is_err());
    assert_eq!(lock::check(&p).unwrap().sealed, 0);

    // 没法试的：没有 reference_run；命令不读输入；另一台机器上采集的。
    assert_eq!(declare("tests/oracle/plain", "", "shuffle-lines").conflicts.len(), 1);
    capture("tests/oracle/fixed", "sort tests/fixtures/plain/in.txt > {out}/out.txt");
    assert!(declare("tests/oracle/fixed", &run("tests/oracle/fixed"), "shuffle-lines").conflicts[0].contains("{input}"));
    capture("tests/oracle/away", command);
    let record = fs::read_to_string(p.path("tests/oracle/away/RUN.json")).unwrap();
    let mut value: serde_json::Value = serde_json::from_str(&record).unwrap();
    value["host"] = "elsewhere".into();
    write(&p.root, "tests/oracle/away/RUN.json", &value.to_string());
    assert_eq!(declare("tests/oracle/away", &run("tests/oracle/away"), "shuffle-lines").conflicts.len(), 1);
    fs::remove_dir_all(p.path("tests/oracle/away")).unwrap();
    fs::remove_dir_all(p.path("tests/oracle/fixed")).unwrap();

    // 阶段计数来自另一次采集（插桩的副本）时，不要求这一次也写出来。
    write(&p.root, "tests/oracle/stages/stages.json", "{\"stages\": []}");
    let staged = format!("{}    stages: tests/oracle/stages/stages.json\n", run("tests/oracle/plain"));
    assert!(declare("tests/oracle/plain", &staged, "shuffle-lines").conflicts.is_empty());
    fs::remove_dir_all(p.path("tests/oracle/stages")).unwrap();

    // 成立的照常封存。
    let audit = declare("tests/oracle/plain", &run("tests/oracle/plain"), "shuffle-lines");
    assert!(audit.conflicts.is_empty() && audit.unverified.is_empty() && audit.passed.len() == 1, "{audit:?}");
    steady::seal(&p).unwrap();
    assert!(lock::load(&p).unwrap().evidence.contains_key(path));
}
