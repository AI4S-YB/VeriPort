//! 交叉检验的端到端检查。“实现”用 shell 脚本代替，免得测试依赖编译器。

use std::fs;
use std::path::{Path, PathBuf};

use veriport_core::crosscheck::{self, Options, ProbeTally, Record};
use veriport_core::findings::{self, Class, Status};
use veriport_core::report::{self, Verdict};
use veriport_core::{corpus, lock, shadow, template, Project};

/// 参考软件：把每行转成大写。
const GOOD: &str = "tr a-z A-Z < \"$1/in.txt\" > \"$2/out.txt\"\n";
/// 清单看不见的错误：丢掉空行。夹具里没有空行，差分和变形检查都通过。
const DROPS_BLANK: &str = "tr a-z A-Z < \"$1/in.txt\" | sed '/^$/d' > \"$2/out.txt\"\n";

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-xc-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    fs::canonicalize(dir).unwrap()
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

const PROBES: &str = r#"probes:
  - id: p-lines
    milestone: M1
    input: tests/fixtures/c1
    run: "sh {bin} {input} {out}"
    reference: "tr a-z A-Z < {input}/in.txt > {out}/out.txt"
    outputs:
      - { path: out.txt }
      - { path: exit_code.txt }
    mutate: { file: in.txt, ops: [blank-lines, dup-lines, drop-lines, shuffle-lines], rounds: 2 }
    count: 40
"#;

/// 一个已批准、已封存的项目，实现是 `src/tool.sh`。
fn project(name: &str, tool: &str, probes: &str) -> Project {
    project_in(&scratch(name).join("project"), tool, probes)
}

fn project_in(root: &Path, tool: &str, probes: &str) -> Project {
    let root = root.to_path_buf();
    fs::create_dir_all(&root).unwrap();
    template::init(&root, "重写 upper").unwrap();
    let contract = fs::read_to_string(root.join("veriport/contract.yaml")).unwrap();
    write(&root, "veriport/contract.yaml", &contract.replacen("  name: \"\"", "  name: upper", 1));
    write(&root, "veriport/milestones.yaml", "milestones:\n  - id: M1\n    title: 转大写\n    oracle: 输出\n    acceptance: m1\n");
    let lines: String = (0..30).map(|n| format!("line {n} alpha\n")).collect();
    write(&root, "tests/fixtures/c1/in.txt", &lines);
    write(&root, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"\"\nunit: \"\"\nbin: src/tool.sh\n");
    write(&root, "tests/acceptance/probes/m1.yaml", probes);
    write(&root, "src/tool.sh", tool);
    let project = Project::discover(&root).unwrap();
    lock::approve(&project, "auto").unwrap();
    lock::seal(&project).unwrap();
    project
}

fn check(project: &Project, peer: Option<PathBuf>) -> Record {
    let mut seen: Vec<ProbeTally> = Vec::new();
    let mut progress = |tally: &ProbeTally| seen.push(tally.clone());
    let record = crosscheck::run(Options {
        root: project.root.clone(),
        peer,
        seed: 7,
        count: None,
        only: Vec::new(),
        sandbox: "auto".to_string(),
        keep_work: false,
        minimize: true,
        progress: &mut progress,
    })
    .unwrap();
    assert_eq!(seen.len(), record.probes.len());
    record
}

#[test]
fn a_smaller_sample_cannot_clear_a_previous_finding() {
    let project = project("short-sample", "exit 2\n", &PROBES.replace("count: 40", "count: 2"));
    assert!(!check(&project, None).created().is_empty());
    write(&project.root, "src/tool.sh", GOOD);
    let record = crosscheck::run(Options {
        root: project.root.clone(),
        peer: None,
        seed: 7,
        count: Some(1),
        only: Vec::new(),
        sandbox: "auto".into(),
        keep_work: false,
        minimize: false,
        progress: &mut |_| {},
    }).unwrap();
    assert_eq!(record.probes[0].agree, 1);
    assert!(!record.complete && record.now_passing.is_empty());

    // Simulate the complete flag written by legacy versions for --count 1.
    let mut legacy = record;
    legacy.complete = true;
    write(&project.root, "validation/crosscheck/legacy.json", &serde_json::to_string(&legacy).unwrap());
    assert!(crosscheck::current(&project, &legacy.candidate, &legacy.contract)
        .is_none_or(|(_, stale)| stale));
}

#[test]
fn reference_timeout_is_inconclusive_even_if_the_peer_agrees() {
    let probes = PROBES.replace("count: 40", "count: 1\n    reference_timeout: 0.1\n    adjudicate: always")
        .replace("tr a-z A-Z < {input}/in.txt > {out}/out.txt", "exec sleep 2");
    let project = project("no-answer", GOOD, &probes);
    let peer = project.root.parent().unwrap().join("peer");
    shadow::prepare(&project, &peer).unwrap();
    write(&peer, "src/tool.sh", GOOD);
    for other in [None, Some(peer)] {
        let record = check(&project, other);
        let p = &record.probes[0];
        assert_eq!((p.reference_timeout, p.reference_ran, p.agree, p.unresolved), (1, 0, 0, 1));
        assert!(!record.complete && record.created().is_empty() && record.now_passing.is_empty());
        assert!(crosscheck::current(&project, &record.candidate, &record.contract).is_none());
    }
}

#[test]
fn shrinking_against_a_peer_cannot_substitute_its_answer_for_the_reference() {
    // The peer is correct on the original input only. Shrinking to empty
    // would make the peer wrong, and the candidate correct.
    let probes = PROBES.replace("count: 40", "count: 1")
        .replace("ops: [blank-lines, dup-lines, drop-lines, shuffle-lines]", "ops: [dup-lines]");
    let project = project("peer-shrink", "printf '' > \"$2/out.txt\"\n", &probes);
    let peer = project.root.parent().unwrap().join("peer");
    shadow::prepare(&project, &peer).unwrap();
    write(&peer, "src/tool.sh", &format!("{GOOD}if [ ! -s \"$1/in.txt\" ]; then echo bad > \"$2/out.txt\"; fi\n"));
    let previous = project.path("tests/regression/xc-p-lines-1/input/in.txt");
    fs::create_dir_all(previous.parent().unwrap()).unwrap();
    fs::write(&previous, "preserved").unwrap();
    let record = check(&project, Some(peer));
    assert_eq!(record.probes[0].candidate_wrong, 1);
    let findings = findings::load_all(&project).unwrap();
    let repro = project.path(&findings[0].repro);
    assert_eq!(fs::read_to_string(previous).unwrap(), "preserved");
    let original = fs::read_to_string(repro.join("input/in.txt")).unwrap();
    assert!(!original.is_empty());
    assert_eq!(fs::read_to_string(repro.join("expected/out.txt")).unwrap(), original.to_ascii_uppercase());
    assert_eq!(fs::read_to_string(repro.join("actual/out.txt")).unwrap(), "");
}

#[test]
fn finds_and_shrinks_a_bug_the_checklist_cannot_see() {
    // 这些断言核对的是中文输出；英文输出另有测试。
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let project = project("fuzz", DROPS_BLANK, PROBES);
    let record = check(&project, None);
    let tally = &record.probes[0];
    assert_eq!(tally.inputs, 40);
    assert!(tally.candidate_wrong > 0, "应当有输入暴露丢空行的错误：{tally:?}");
    assert_eq!(tally.candidate_wrong + tally.agree, 40);
    assert_eq!(tally.reference_ran, 40, "没有对照实现时，每份输入都由参考软件裁决");
    assert_eq!(tally.findings.len(), 1, "同一类分歧只记一条发现");

    let all = findings::load_all(&project).unwrap();
    let finding = all.iter().find(|f| f.id == tally.findings[0]).unwrap();
    assert_eq!(finding.class, Class::Untriaged);
    assert_eq!(finding.source, "crosscheck:p-lines/candidate-wrong/out.txt");
    assert_eq!(finding.affected as usize, tally.candidate_wrong);

    // 复现输入被缩减到只剩那个空行；保存的两份输出对应这份输入。
    let repro = project.path(&finding.repro);
    assert_eq!(fs::read_to_string(repro.join("input/in.txt")).unwrap(), "\n");
    assert_eq!(fs::read_to_string(repro.join("expected/out.txt")).unwrap(), "\n");
    assert_eq!(fs::read_to_string(repro.join("actual/out.txt")).unwrap(), "");
    // 夹具本身没有被变异改动，已锁定的证据完好。
    assert!(lock::check(&project).unwrap().intact());

    // 再跑一次不会重复建记录；修好之后，记录进入“等待核实关闭”。
    assert!(check(&project, None).created().is_empty());
    write(&project.root, "src/tool.sh", GOOD);
    let fixed = check(&project, None);
    assert_eq!(fixed.disagreements(), 0);
    assert_eq!(fixed.now_passing, vec![finding.id.clone()]);
}

#[test]
fn peer_disagreement_is_settled_by_the_reference() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    // 实现是对的，对照实现丢空行：参考软件裁决后不算本项目的发现。
    let project = project("peer-wrong", GOOD, PROBES);
    let peer = project.root.parent().unwrap().join("peer");
    let outcome = shadow::prepare(&project, &peer).unwrap();
    assert!(outcome.created && outcome.left_out == 1);
    assert!(!peer.join("src/tool.sh").exists(), "副本里不能有第一份实现的代码");
    assert!(peer.join("tests/acceptance/probes/m1.yaml").is_file());
    assert_eq!(shadow::origin(&peer).as_deref(), Some(project.root.as_path()));
    write(&peer, "src/tool.sh", DROPS_BLANK);

    let record = check(&project, Some(peer.clone()));
    let tally = &record.probes[0];
    assert!(tally.peer_wrong > 0 && tally.candidate_wrong == 0 && tally.unresolved == 0, "{tally:?}");
    assert_eq!(tally.reference_ran, tally.peer_wrong, "只有出现分歧的输入才运行参考软件");
    assert!(record.created().is_empty() && findings::load_all(&project).unwrap().is_empty());

    // 反过来：实现丢空行，对照实现是对的。
    write(&project.root, "src/tool.sh", DROPS_BLANK);
    write(&peer, "src/tool.sh", GOOD);
    let record = check(&project, Some(peer.clone()));
    assert!(record.probes[0].candidate_wrong > 0 && record.probes[0].peer_wrong == 0);
    assert_eq!(record.created().len(), 1);

    // 验收证据增补后，同步到副本，不碰副本的实现。
    write(&project.root, "tests/fixtures/c2/in.txt", "more\n");
    lock::seal(&project).unwrap();
    let synced = shadow::prepare(&project, &peer).unwrap();
    assert!(!synced.created && synced.copied >= 2);
    assert_eq!(fs::read_to_string(peer.join("tests/fixtures/c2/in.txt")).unwrap(), "more\n");
    assert_eq!(fs::read_to_string(peer.join("src/tool.sh")).unwrap(), GOOD);
    assert!(lock::check(&Project::discover(&peer).unwrap()).unwrap().intact());
}

#[test]
fn without_a_reference_disagreements_stay_unresolved() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let probes = PROBES.replace("    reference: \"tr a-z A-Z < {input}/in.txt > {out}/out.txt\"\n", "");
    let project = project("unresolved", DROPS_BLANK, &probes);
    // 没有参考命令又没有对照实现，无从比起。
    let mut progress = |_: &ProbeTally| {};
    let error = crosscheck::run(Options {
        root: project.root.clone(),
        peer: None,
        seed: 7,
        count: None,
        only: Vec::new(),
        sandbox: "none".to_string(),
        keep_work: false,
        minimize: true,
        progress: &mut progress,
    })
    .unwrap_err();
    assert!(format!("{error:#}").contains("没有可用的参考命令"));

    let peer = project.root.parent().unwrap().join("peer");
    shadow::prepare(&project, &peer).unwrap();
    write(&peer, "src/tool.sh", GOOD);
    let record = check(&project, Some(peer));
    let tally = &record.probes[0];
    assert!(tally.unresolved > 0 && tally.candidate_wrong == 0 && tally.reference_ran == 0, "{tally:?}");
    let all = findings::load_all(&project).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].source, "crosscheck:p-lines/unresolved/out.txt");
    assert!(all[0].status == Status::Open && all[0].title.contains("没有裁决"));
}

#[test]
fn contract_can_require_a_crosscheck_of_the_current_code() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let project = project("gate", GOOD, PROBES);
    let blocked = |project: &Project| {
        report::summarize(project).unwrap().blockers.iter().any(|blocker| blocker.contains("交叉检验"))
    };
    assert!(!blocked(&project), "默认不要求交叉检验");

    let contract = fs::read_to_string(project.path("veriport/contract.yaml")).unwrap();
    assert!(contract.contains("require_crosscheck: false"), "模板应当列出这个开关");
    write(&project.root, "veriport/contract.yaml", &contract.replace("require_crosscheck: false", "require_crosscheck: true"));
    lock::relock(&project, "测试").unwrap();
    assert!(blocked(&project), "要求了但还没做");

    let record = check(&project, None);
    assert_eq!(record.disagreements(), 0);
    let summary = report::summarize(&project).unwrap();
    assert!(!blocked(&project));
    assert!(summary.crosscheck_text().contains("40 份输入") && summary.crosscheck_text().contains("没有分歧"));
    assert_ne!(summary.verdict, Verdict::Tampered);

    // 代码改动后，上一次的结果不再算数。
    write(&project.root, "src/tool.sh", &format!("{GOOD}# changed\n"));
    assert!(blocked(&project));
    assert!(report::summarize(&project).unwrap().crosscheck_text().contains("有改动"));
}

#[test]
fn inputs_found_in_one_port_catch_the_same_bug_in_another() {
    veriport_core::lang::set_for_thread(veriport_core::lang::Lang::Zh);
    let base = scratch("corpus");
    let library = base.join("library");

    // 第一次移植：探测带“插入空行”的变异，查出了丢空行的 bug，留下缩减后的分歧输入。
    let first = project_in(&base.join("port-a"), DROPS_BLANK, PROBES);
    assert!(check(&first, None).disagreements() > 0);
    let exported = corpus::export(&first, &library, None, corpus::DEFAULT_MAX_BYTES).unwrap();
    assert_eq!(exported.reference, "upper");
    let kinds: Vec<&str> = exported.added.iter().map(|entry| entry.kind.as_str()).collect();
    assert!(kinds.contains(&"probe") && kinds.contains(&"repro"), "{kinds:?}");
    // 再导出一次不会重复入库。
    let again = corpus::export(&first, &library, None, corpus::DEFAULT_MAX_BYTES).unwrap();
    assert_eq!((again.added.len(), again.known), (0, exported.added.len()));

    // 第二次移植：同一个参考软件，同样的 bug，但自己的探测没有那种变异，夹具里也没有空行，查不出来。
    // 它的输入目录里另有一个运行时要读的辅助文件。
    let weak = PROBES.replace("ops: [blank-lines, dup-lines, drop-lines, shuffle-lines]", "ops: [dup-lines, shuffle-lines]");
    let second = project_in(&base.join("port-b"), DROPS_BLANK, &weak);
    write(&second.root, "tests/fixtures/c1/NOTE.md", "本地夹具的说明\n");
    lock::seal(&second).unwrap();
    assert_eq!(check(&second, None).disagreements(), 0);

    // 库里的条目对它来说都是新的，都能套用它自己的探测 p-lines。
    let options = corpus::Options { max_count: 30, ..Default::default() };
    let status = corpus::status(&second, &library, &options).unwrap();
    assert_eq!((status.ready.len(), status.unmatched.len(), status.own), (exported.added.len(), 0, 0));
    assert!(status.ready.iter().all(|plan| plan.template == "p-lines" && plan.take == [("in.txt".to_string(), "in.txt".to_string())]));

    let imported = corpus::import(&second, &library, &options).unwrap();
    let file = imported.file.expect("应当写出一个探测文件");
    assert!(file.starts_with("tests/acceptance/probes/corpus-"));
    let probes = crosscheck::load(&second.root).unwrap();
    let shared: Vec<_> = probes.iter().filter(|probe| probe.id.starts_with(corpus::PROBE_PREFIX)).collect();
    assert!(shared.len() > exported.added.len(), "带变异的条目另有一个不带变异的探测");
    // 输入目录是本地模板的现场，只有数据文件换成了库里的。
    for probe in &shared {
        assert!(second.path(&probe.input).join("NOTE.md").is_file());
        assert_eq!(probe.run, "sh {bin} {input} {out}");
    }
    // 导入的是验收证据：封存之前报告不认。
    assert!(!lock::check(&second).unwrap().unsealed.is_empty());
    lock::seal(&second).unwrap();

    // 导入之后，同样的 bug 被查出来了，而且是导入的探测查出来的。
    let record = check(&second, None);
    let caught: Vec<&str> =
        record.probes.iter().filter(|tally| tally.candidate_wrong > 0).map(|tally| tally.id.as_str()).collect();
    assert!(!caught.is_empty() && caught.iter().all(|id| id.starts_with(corpus::PROBE_PREFIX)), "{caught:?}");
    let summary = report::summarize(&second).unwrap();
    assert_eq!(summary.thickness.shared_probes, shared.len());
    assert!(summary.thickness.escaped_crosscheck > 0);

    // 导入过的不再导入；第二个项目导出时，导入来的探测不会被当成自己的再存一遍。
    let status = corpus::status(&second, &library, &options).unwrap();
    assert_eq!((status.ready.len(), status.imported), (0, exported.added.len()));
    assert!(corpus::import(&second, &library, &options).unwrap().file.is_none());
    let back = corpus::export(&second, &library, None, corpus::DEFAULT_MAX_BYTES).unwrap();
    assert!(back.added.iter().all(|entry| !entry.origin_id.starts_with(corpus::PROBE_PREFIX)));

    // 契约里参考软件的名字后面带着说明的，归到同一格；完全不同的名字要用 --shelf 指定。
    assert_eq!(corpus::slug("Upper（某仓库 misc 目录下的脚本）"), "upper");
    assert_eq!(corpus::slug("calculate_map_resolution.sh"), "calculate-map-resolution-sh");
    let elsewhere = corpus::Options { shelf: Some("lower".to_string()), ..options.clone() };
    let status = corpus::status(&second, &library, &elsewhere).unwrap();
    assert_eq!((status.total, status.other_shelves.len()), (0, 1));
    assert_eq!(status.other_shelves[0].0, "upper");

    // 文件名对不上的条目没有模板可用；给了文件名对照之后可以导入。
    let renamed = PROBES.replace("in.txt", "reads.txt").replace("id: p-lines", "id: p-reads");
    let third = project_in(&base.join("port-c"), "tr a-z A-Z < \"$1/reads.txt\" | sed '/^$/d' > \"$2/out.txt\"\n", &renamed);
    fs::rename(third.path("tests/fixtures/c1/in.txt"), third.path("tests/fixtures/c1/reads.txt")).unwrap();
    let status = corpus::status(&third, &library, &options).unwrap();
    assert!(status.ready.is_empty() && !status.unmatched.is_empty());
    let mapped = corpus::Options { map: vec![("in.txt".to_string(), "reads.txt".to_string())], ..options.clone() };
    let status = corpus::status(&third, &library, &mapped).unwrap();
    assert!(status.unmatched.is_empty() && status.ready.iter().all(|plan| plan.template == "p-reads"));
}
