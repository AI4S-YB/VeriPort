//! 并行的里程碑：能不能开始、分支里有什么、审查最多两轮、合并只放行全部通过的代码。
#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use veriport_core::branches::{self, Merge};
use veriport_core::findings::{self, Class, Status};
use veriport_core::guard::{evaluate_hook, Decision, HookInput};
use veriport_core::history::{self, Kind};
use veriport_core::{events, launch, lock, report, shadow, template, Project};

const SEALED: &str = "tests/acceptance/cases";

fn write(project: &Project, rel: &str, text: &str) {
    let path = project.path(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn read(project: &Project, rel: &str) -> String {
    fs::read_to_string(project.path(rel)).unwrap()
}

/// 一个里程碑的验收用例：`src/<id>.sh` 要打印出自己的编号。
fn case(project: &Project, id: &str) {
    write(project, &format!("tests/fixtures/{id}/in.txt"), "x\n");
    write(project, &format!("tests/oracle/{id}/out.txt"), &format!("{id}\n"));
    write(
        project,
        &format!("{SEALED}/{id}.yaml"),
        &format!("cases:\n  - id: c-{id}\n    milestone: {id}\n    input: tests/fixtures/{id}\n    run: \"sh {{bin}} {id} {{out}}\"\n    outputs:\n      - {{ path: out.txt, oracle: tests/oracle/{id}/out.txt }}\n"),
    );
}

/// M1 是公共的部分；M2、M3 都只依赖它；M4 依赖 M2 和 M3；M5 没写依赖，所以等 M4。
fn project(name: &str) -> Project {
    let dir = std::env::temp_dir().join(format!("veriport-branches-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let root = fs::canonicalize(dir).unwrap().join("tool-rs");
    template::init(&root, "rewrite tool").unwrap();
    let project = Project::discover(&root).unwrap();
    let contract = read(&project, "veriport/contract.yaml");
    write(&project, "veriport/contract.yaml", &contract.replacen("  name: \"\"", "  name: tool", 1));
    let milestone = |id: &str, needs: &str| format!("  - id: {id}\n    title: part {id}\n{needs}    oracle: output\n    acceptance: {id}\n");
    write(
        &project,
        "veriport/milestones.yaml",
        &["milestones:\n".to_string(), milestone("M1", "    needs: []\n"), milestone("M2", "    needs: [M1]\n"), milestone("M3", "    needs: M1\n"), milestone("M4", "    needs: [M2, M3]\n"), milestone("M5", "")].concat(),
    );
    write(&project, "tests/acceptance/candidate.yaml", "sources: [\"src/**\"]\nbuild: \"\"\nunit: \"\"\nbin: src/tool.sh\n");
    for id in ["M1", "M2", "M3"] {
        case(&project, id);
    }
    lock::approve(&project, "auto").unwrap();
    lock::seal(&project).unwrap();
    project
}

fn implement(project: &Project, id: &str) {
    write(project, &format!("src/{id}.sh"), &format!("echo {id} > \"$1/out.txt\"\n"));
}

const TOOL: &str = "# top\n\n\n\nsh \"$(dirname \"$0\")/$1.sh\" \"$2\"\n\n\n\n# end\n";

fn open(project: &Project, id: &str) -> Project {
    Project { root: branches::start(project, id, 2).unwrap() }
}

fn merged(project: &Project, id: &str) {
    match branches::merge(project, id, "auto").unwrap() {
        Merge::Done { .. } => {}
        Merge::Conflicts(files) => panic!("{id}: {files:?}"),
        Merge::Failed { attestation, .. } => panic!("{id}: {:#?}", attestation.body().unwrap().outcome.failed()),
    }
}

/// M1 做完并合并。
fn with_first(name: &str) -> Project {
    let p = project(name);
    let one = open(&p, "M1");
    write(&one, "src/tool.sh", TOOL);
    implement(&one, "M1");
    branches::review(&p, "M1", &[]).unwrap();
    merged(&p, "M1");
    p
}

#[test]
fn a_reviewed_branch_still_needs_portable_code_before_merge_or_submission() {
    let p = project("audited-merge");
    let one = open(&p, "M1");
    write(&one, "src/tool.sh", TOOL);
    implement(&one, "M1");
    write(&one, "src/diagnostic.rs", r#"fn locate() { let _ = std::fs::read_dir("tests/fixtures"); }"#);
    branches::review(&p, "M1", &[]).unwrap();
    let error = branches::merge(&p, "M1", "auto").err().unwrap();
    assert!(error.to_string().contains("src/diagnostic.rs:1"), "{error}");
    assert!(!p.path("src/diagnostic.rs").exists());
    assert_eq!(branches::load(&p).unwrap()["M1"].reviews.len(), 1);
    assert!(events::load(&p).iter().any(|e| e.kind == "oversight-pause" && e.title.contains("M1")));
    let package = || veriport_core::attest::pack_submission(&one, &["src/**".to_owned()]);
    assert!(package().unwrap_err().to_string().contains("src/diagnostic.rs:1"));
    write(&one, "src/diagnostic.rs", "fn locate() {}");
    package().unwrap();
    merged(&p, "M1");
    assert_eq!(branches::load(&p).unwrap()["M1"].reviews.len(), 1);
}

fn ids(milestones: &[veriport_core::project::Milestone]) -> Vec<&str> {
    milestones.iter().map(|milestone| milestone.id.as_str()).collect()
}

fn unmet(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

#[test]
fn what_can_start_follows_the_needs_and_the_users_limit() {
    let p = project("plan");
    let plan = branches::plan(&p, 2).unwrap();
    assert_eq!((ids(&plan.ready), plan.free), (vec!["M1"], 2));
    assert_eq!(plan.waiting.iter().map(|waiting| (waiting.milestone.id.as_str(), waiting.on.join(","))).collect::<Vec<_>>(), [("M2", "M1".into()), ("M3", "M1".into()), ("M4", "M2,M3".into()), ("M5", "M4".to_string())]);
    assert!(plan.prepare.is_empty(), "M4 还有两层依赖，不提前封存");
    assert!(branches::start(&p, "M2", 2).unwrap_err().to_string().contains("M1"));
    assert!(branches::start(&p, "M9", 2).is_err());

    let p = with_first("limit");
    assert_eq!(branches::plan(&p, 2).unwrap().prepare, ["M4"]);
    assert_eq!(ids(&branches::plan(&p, 2).unwrap().ready), ["M2", "M3"]);
    let two = open(&p, "M2");
    assert!(branches::start(&p, "M2", 2).is_err(), "已经开着了");
    let full = branches::start(&p, "M3", 1).unwrap_err().to_string();
    assert!(full.contains("M2") && full.contains('1'), "{full}");
    open(&p, "M3");
    assert_eq!(p.state().unwrap().milestones["M3"], "in_progress");
    // 开着的分支不能标成通过；卡住的不占名额。
    assert!(p.set_milestone("M2", "passed").is_err());
    p.set_milestone("M2", "blocked").unwrap();
    assert_eq!(branches::plan(&p, 2).unwrap().free, 1);
    // 分支不是另一个项目。
    assert_eq!(launch::projects(p.root.parent().unwrap()), [p.root.clone()]);
    assert!(branches::start(&two, "M3", 2).is_err());
}

#[test]
fn needs_are_checked_before_the_contract_is_approved() {
    let p = project("needs");
    for (from, to, says) in [("needs: [M1]", "needs: [M7]", "M7"), ("needs: []", "needs: [M4]", "M"), ("id: M3", "id: M2", "M2")] {
        let good = read(&p, "veriport/milestones.yaml");
        write(&p, "veriport/milestones.yaml", &good.replacen(from, to, 1));
        let error = p.needs().unwrap_err().to_string();
        assert!(error.contains(says), "{to}: {error}");
        write(&p, "veriport/milestones.yaml", &good);
    }
}

#[test]
fn a_branch_gets_the_code_and_the_sealed_evidence_only() {
    let p = with_first("content");
    write(&p, "tests/fixtures/draft/in.txt", "half written\n");
    write(&p, "references/upstream/a.c", "x\n");
    let two = open(&p, "M2");
    assert_eq!(two.root, p.root.with_file_name("tool-rs-M2"));
    assert!(two.path("src/M1.sh").is_file() && two.path("references/upstream/a.c").is_file());
    assert!(!two.path("tests/fixtures/draft").exists(), "没封存的不带过去");
    assert!(!two.path("veriport/branches.json").exists() && !two.path("veriport/events.jsonl").exists());
    let status = Command::new("git").arg("-C").arg(&two.root).args(["status", "--porcelain"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&status.stdout), "");
    // 分支里只检查自己和已经合并的，M3 的用例不算。
    implement(&two, "M2");
    let outcome = veriport_core::attest::evaluate_local(&two, "auto", false).unwrap().body().unwrap().outcome;
    assert_eq!((outcome.cases_run, outcome.not_due, outcome.failed().len()), (2, 1, 0));
    assert_eq!(branches::changes(&p, "M2").unwrap().iter().map(|change| change.path.as_str()).collect::<Vec<_>>(), ["src/M2.sh"]);
    // 事情都记在主项目的日志里。
    let before = events::load(&p).len();
    events::record(&two, "eval", "Local evaluation", "");
    let all = events::load(&p);
    assert_eq!(all.len(), before + 1);
    assert!(all.last().unwrap().title.starts_with("[M2] "));

    // 后来封存的检查，更新一次就有了。
    case(&p, "M4");
    fs::remove_dir_all(p.path("tests/fixtures/draft")).unwrap();
    lock::seal(&p).unwrap();
    branches::update(&p, "M2").unwrap();
    assert!(two.path("tests/acceptance/cases/M4.yaml").is_file());
}

#[test]
fn two_milestones_merge_one_after_the_other() {
    let p = with_first("two");
    let (two, three) = (open(&p, "M2"), open(&p, "M3"));
    implement(&two, "M2");
    write(&two, "src/tool.sh", &TOOL.replace("# top", "# top, with M2"));
    write(&two, "tests/oracle/M1/out.txt", "forged\n");
    write(&two, "decisions/queue.md", &format!("{}| QM2-1 | a |\n", read(&two, "decisions/queue.md")));
    implement(&three, "M3");
    write(&three, "src/tool.sh", &TOOL.replace("# end", "# end, with M3"));
    write(&three, "decisions/queue.md", &format!("{}| QM3-1 | b |\n", read(&three, "decisions/queue.md")));

    assert!(branches::merge(&p, "M2", "auto").err().unwrap().to_string().contains("review"), "没审查不能合并");
    branches::review(&p, "M2", &[]).unwrap();
    merged(&p, "M2");
    assert!(!two.root.exists(), "合并之后目录删掉");
    assert_eq!(read(&p, "tests/oracle/M1/out.txt"), "M1\n", "分支里的参考结果不带回来");
    assert!(p.set_milestone("M2", "passed").is_ok());

    branches::review(&p, "M3", &[]).unwrap();
    merged(&p, "M3");
    let tool = read(&p, "src/tool.sh");
    assert!(tool.contains("with M2") && tool.contains("with M3"), "{tool}");
    let queue = read(&p, "decisions/queue.md");
    assert!(queue.contains("QM2-1") && queue.contains("QM3-1"), "{queue}");
    assert_eq!(ids(&branches::plan(&p, 2).unwrap().ready), ["M4"]);
    let kinds: Vec<Kind> = history::list(&p, 0).unwrap().iter().map(|one| one.kind).collect();
    assert_eq!(kinds.iter().filter(|kind| **kind == Kind::Merge).count(), 3);
    assert!(findings::load_all(&p).unwrap().is_empty(), "没轮到的里程碑不建发现");
}

#[test]
fn a_conflict_stays_in_the_branch() {
    let p = with_first("conflict");
    let (two, three) = (open(&p, "M2"), open(&p, "M3"));
    for (own, id) in [(&two, "M2"), (&three, "M3")] {
        implement(own, id);
        write(own, "src/tool.sh", &TOOL.replace("# top", &format!("# {id}")));
        branches::review(&p, id, &[]).unwrap();
    }
    merged(&p, "M2");
    let before = read(&p, "src/tool.sh");
    assert!(matches!(branches::merge(&p, "M3", "auto").unwrap(), Merge::Conflicts(files) if files == ["src/tool.sh"]));
    assert_eq!(read(&p, "src/tool.sh"), before);
    assert!(!p.path("src/M3.sh").exists());
    assert!(read(&three, "src/tool.sh").contains("<<<<<<< this branch"));
    assert!(branches::merge(&p, "M3", "auto").err().unwrap().to_string().contains("src/tool.sh"), "标记还在就不合并");
    write(&three, "src/tool.sh", &TOOL.replace("# top", "# M2 and M3"));
    merged(&p, "M3");
    assert!(read(&p, "src/tool.sh").contains("# M2 and M3"));
}

#[test]
fn failing_checks_leave_the_project_untouched() {
    let p = with_first("failing");
    let two = open(&p, "M2");
    implement(&two, "M2");
    // 自己的过了，但弄坏了已经合并的 M1。
    write(&two, "src/M1.sh", "echo broken > \"$1/out.txt\"\n");
    branches::review(&p, "M2", &[]).unwrap();
    let Merge::Failed { findings: created, attempts, .. } = branches::merge(&p, "M2", "auto").unwrap() else { panic!() };
    assert_eq!((created.len(), attempts), (1, 1));
    assert!(!p.path("src/M2.sh").exists());
    assert!(read(&p, "src/M1.sh").contains("echo M1"));
    assert!(branches::is_open(&p, "M2"));
    // 修好之后直接合并，不用再审。
    implement(&two, "M1");
    merged(&p, "M2");
}

#[test]
fn at_most_two_reviews_then_the_checks_decide() {
    let p = with_first("review");
    let two = open(&p, "M2");
    implement(&two, "M2");
    let first = branches::review(&p, "M2", &unmet(&["option -k: ignored", "empty input: crashes"])).unwrap();
    assert_eq!((first.round, first.met, first.findings.len()), (1, false, 0));
    assert!(branches::merge(&p, "M2", "auto").is_err(), "第一轮不满足，还要再审一轮");
    let second = branches::review(&p, "M2", &unmet(&["empty input: crashes"])).unwrap();
    assert_eq!((second.round, second.findings.len()), (2, 1));
    let third = branches::review(&p, "M2", &[]).unwrap_err().to_string();
    assert!(third.contains("no further"), "{third}");
    let finding = findings::load_all(&p).unwrap().remove(0);
    assert_eq!((finding.class, finding.status, finding.source.as_str()), (Class::Untriaged, Status::Open, "review:M2/1"));
    // 放弃再重开也不会多出轮数。
    branches::drop_branch(&p, "M2").unwrap();
    assert_eq!(p.state().unwrap().milestones["M2"], "pending");
    let two = open(&p, "M2");
    assert!(!two.path("src/M2.sh").exists());
    assert!(branches::review(&p, "M2", &[]).is_err());
    implement(&two, "M2");
    merged(&p, "M2");
}

#[test]
fn a_merged_milestone_can_be_reopened_for_fixes() {
    let p = with_first("reopen");
    let shown = || report::summarize(&p).unwrap().milestones.iter().map(|row| row.shown().to_string()).collect::<Vec<_>>();
    assert_eq!(shown()[..2], ["merged", "pending"], "合并了还没有通过的单独显示");
    let one = open(&p, "M1");
    assert_eq!(shown()[0], "in_progress", "正在修");
    write(&one, "src/M1.sh", "echo M1 > \"$1/out.txt\" # fixed\n");
    assert!(branches::review(&p, "M1", &[]).is_err(), "修复不审查");
    assert_eq!(ids(&branches::plan(&p, 3).unwrap().ready), ["M2", "M3"], "它的代码还在主项目里");
    merged(&p, "M1");
    assert!(read(&p, "src/M1.sh").contains("fixed"));
    assert_eq!(shown()[0], "merged");
    p.set_milestone("M1", "passed").unwrap();
    assert_eq!(shown()[0], "passed");
}

#[test]
fn the_shadow_has_its_own_branches_and_no_review() {
    let p = project("shadow");
    let root = p.root.with_file_name("tool-rs-shadow");
    shadow::prepare(&p, &root).unwrap();
    let other = Project { root };
    let one = open(&other, "M1");
    assert_eq!(one.root, p.root.with_file_name("tool-rs-shadow-M1"));
    assert_eq!(launch::projects(p.root.parent().unwrap()), [p.root.clone()], "副本不是另一个项目");
    assert_eq!(launch::projects(&other.root)[0], other.root, "直接打开副本时看的就是它");
    write(&one, "src/tool.sh", TOOL);
    implement(&one, "M1");
    assert!(branches::review(&other, "M1", &[]).is_err());
    merged(&other, "M1");
    assert!(other.path("src/M1.sh").is_file() && !p.path("src").join("M1.sh").exists());
    assert_eq!(ids(&branches::plan(&p, 2).unwrap().ready), ["M1"]);
}

#[test]
fn going_back_undoes_later_merges() {
    let p = with_first("back");
    let first = history::latest(&p).unwrap();
    let two = open(&p, "M2");
    implement(&two, "M2");
    branches::review(&p, "M2", &[]).unwrap();
    merged(&p, "M2");
    history::rollback(&p, "tester", &first).unwrap();
    assert!(!p.path("src/M2.sh").exists() && p.path("src/M1.sh").exists());
    assert_eq!(ids(&branches::plan(&p, 2).unwrap().ready), ["M2", "M3"]);
}

#[test]
fn projects_without_branches_work_as_before() {
    let p = project("plain");
    p.set_milestone("M1", "in_progress").unwrap();
    write(&p, "src/tool.sh", TOOL);
    let outcome = veriport_core::attest::evaluate_local(&p, "auto", false).unwrap().body().unwrap().outcome;
    assert_eq!((outcome.cases_run, outcome.not_due), (3, 0));
}

/// 有分支之前开始的项目：M1 的代码直接写在主项目里，还差一点就标成了受阻。
#[test]
fn a_project_started_before_branches_can_go_on() {
    let p = project("older");
    p.set_milestone("M1", "blocked").unwrap();
    let waits = |p: &Project| branches::plan(p, 2).unwrap().ready.is_empty() && branches::start(p, "M2", 2).is_err();
    assert!(waits(&p), "还没动手就受阻的，后面的不能开始");
    let evaluate = |p: &Project| {
        let done = veriport_core::attest::evaluate_local(p, "auto", false).unwrap();
        veriport_core::attest::save(p, &done).unwrap();
    };
    evaluate(&p);
    assert!(waits(&p), "评估过、但没有一项通过");

    let root = p.root.with_file_name("tool-rs-shadow");
    shadow::prepare(&p, &root).unwrap();
    let other = Project { root };
    for project in [&p, &other] {
        write(project, "src/tool.sh", TOOL);
        implement(project, "M1");
        assert!(waits(project));
        evaluate(project);
        p.set_milestone("M2", "in_progress").unwrap();
        assert_eq!(ids(&branches::plan(project, 2).unwrap().ready), ["M2", "M3"]);
        let two = open(project, "M2");
        assert!(two.path("src/M1.sh").is_file());
        implement(&two, "M2");
    }
    branches::review(&p, "M2", &[]).unwrap();
    merged(&p, "M2");
    merged(&other, "M2");
    let one = open(&p, "M1");
    assert!(one.path("src/M2.sh").is_file() && branches::review(&p, "M1", &[]).is_err(), "再开 M1 是为了修");
    assert_eq!(ids(&branches::plan(&p, 3).unwrap().ready), ["M3"]);
}

#[test]
fn the_guard_keeps_the_roles_apart() {
    let p = with_first("guard");
    let two = open(&p, "M2");
    // 旧项目的规则文件里没有审查角色，也要管得住。
    let old = read(&two, "veriport/guard.json").replace("\"reviewer\", ", "");
    write(&two, "veriport/guard.json", &old);
    let ask = |project: &Project, role: Option<&str>, tool: &str, input: serde_json::Value| {
        evaluate_hook(&HookInput { cwd: project.root.to_string_lossy().into_owned(), tool_name: tool.into(), tool_input: input, agent_type: role.map(str::to_string), agent_id: None, hook_event_name: None })
    };
    let run = |project: &Project, role: Option<&str>, command: &str| ask(project, role, "Bash", serde_json::json!({"command": command})) == Decision::Allow;
    let edit = |project: &Project, role: Option<&str>, path: &str| ask(project, role, "Write", serde_json::json!({"file_path": path})) == Decision::Allow;
    let (reviewer, implementer) = (Some("veriport:reviewer"), Some("veriport:implementer"));

    assert!(run(&two, reviewer, "veriport branch review M2 --met"));
    assert!(run(&two, reviewer, "veriport eval && veriport branch diff M2"));
    for path in ["src/M2.sh", "decisions/queue.md", "validation/findings/F0001.md"] {
        assert!(!edit(&two, reviewer, path), "{path}");
    }
    assert!(!run(&two, reviewer, "cat holdout/h1/in.txt"));
    assert_ne!(ask(&two, reviewer, "Read", serde_json::json!({"file_path": "holdout/h1/in.txt"})), Decision::Allow);
    for role in [None, implementer, Some("veriport:validator")] {
        assert!(!run(&two, role, "veriport branch review M2 --met"), "{role:?}");
        assert!(!run(&p, role, "veriport branch -C . review M2 --met"), "{role:?}");
        assert!(!run(&p, role, "VERIPORT_PARALLEL=9 veriport branch start M3"), "{role:?}");
        assert!(!edit(&p, role, "veriport/branches.json"), "{role:?}");
    }
    assert!(run(&p, None, "veriport branch start M3") && run(&p, None, "veriport branch merge M2") && run(&p, None, "veriport branch"));
    assert!(!run(&two, implementer, "veriport branch merge M2") && !run(&two, reviewer, "veriport branch merge M2"));

    assert!(edit(&two, implementer, "src/M2.sh") && edit(&two, implementer, "decisions/D-1.md"));
    for path in ["specs/a.md", "tests/acceptance/cases/M9.yaml", "tests/fixtures/x/in.txt", "veriport/milestones.yaml"] {
        assert!(!edit(&two, Some("veriport:validator"), path), "{path}");
    }
    assert!(edit(&p, Some("veriport:validator"), "tests/acceptance/cases/M9.yaml"));

    // 轮数用完，审查 Agent 不再启动。
    let call = |role: &str| ask(&two, None, "Agent", serde_json::json!({"subagent_type": role, "description": "Review M2"})) == Decision::Allow;
    assert!(call("veriport:reviewer"));
    for _ in 0..2 {
        branches::review(&p, "M2", &unmet(&["x: y"])).unwrap();
    }
    assert!(!call("veriport:reviewer") && call("veriport:implementer"));
}

#[test]
fn a_milestone_id_cannot_leave_the_directory() {
    let p = project("slug");
    let text = read(&p, "veriport/milestones.yaml").replace("id: M1\n", "id: ../M1 a\n").replace("[M1]", "[\"../M1 a\"]").replace("needs: M1", "needs: [\"../M1 a\"]");
    lock::relock(&p, "tester").unwrap();
    write(&p, "veriport/milestones.yaml", &text);
    let dir: PathBuf = branches::start(&p, "../M1 a", 2).unwrap();
    assert_eq!(dir.parent(), p.root.parent());
    assert_eq!(dir.file_name().unwrap(), "tool-rs----M1-a");
}
