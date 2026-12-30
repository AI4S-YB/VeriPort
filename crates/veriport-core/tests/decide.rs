//! 等研究者决定的事：列得全、记得对，契约的批准不放宽。

use std::fs;
use std::path::PathBuf;

use veriport_core::project::Project;
use veriport_core::rulings::{self, Kind};
use veriport_core::{decide, events, lock, relaxed, report, template};

/// 一个空的临时目录，各测试互不相干。
fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veriport-decide-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn project(dir: &std::path::Path) -> Project {
    template::init(dir, "rewrite tool in Rust").unwrap();
    Project::discover(dir).unwrap()
}

const WEAK: &str = r#"{"maintenance":"active","maintenance_evidence":"released last month","efficiency":"high","efficiency_evidence":"measured 2 s","at":"2026-01-01T00:00:00+00:00"}"#;
const STRONG: &str = r#"{"maintenance":"abandoned","maintenance_evidence":"last commit 2010","efficiency":"low","efficiency_evidence":"measured 2 h","at":"2026-01-01T00:00:00+00:00"}"#;

fn write_contract(project: &Project) {
    let path = project.path("veriport/contract.yaml");
    let text = fs::read_to_string(&path).unwrap().replacen("  name: \"\"", "  name: \"tool\"", 1).replacen("  version: \"\"", "  version: \"1.2\"", 1);
    fs::write(path, text).unwrap();
    fs::write(project.path("veriport/milestones.yaml"), "milestones:\n  - id: M1\n    title: read input\n").unwrap();
}

#[test]
fn every_kind_is_listed_until_it_is_decided() {
    let dir = empty_dir("list");
    let project = project(&dir);
    assert!(decide::items(&project).unwrap().is_empty());

    fs::write(project.path("veriport/worth.json"), WEAK).unwrap();
    let queue = project.path("decisions/queue.md");
    let text = fs::read_to_string(&queue).unwrap()
        + "| Q1 | **Low depth.** Prints 100 | A. keep. B. report an error | R0001 | 2026 |\n| Q2 | Which limit? | the script's or the comment's | | 2026 |\n";
    fs::write(&queue, text).unwrap();
    let finding = "---\nid: F0001\ntitle: order differs\nclass: reference-defect\nstatus: open\nevidence: tests/oracle/a\ndecided_by: Somebody\n---\n";
    fs::write(project.path("validation/findings/F0001.md"), finding).unwrap();
    let issue = "---\nid: R0001\ntitle: hard-coded genome\nkind: hardcoded\nevidence: line 54\nimpact: other species\naffects_results: \"yes\"\nhandling: reproduced\n---\n";
    fs::create_dir_all(project.path("decisions/reference")).unwrap();
    fs::write(project.path("decisions/reference/R0001.md"), issue).unwrap();
    fs::create_dir_all(project.path("decisions/advice")).unwrap();
    let advice = |id: &str, changes: &str, status: &str| format!("---\nid: {id}\ntitle: t\nkind: performance\nchanges_results: \"{changes}\"\nstatus: {status}\nbasis: b\n---\n");
    fs::write(project.path("decisions/advice/A0001.md"), advice("A0001", "yes", "accepted")).unwrap();
    fs::write(project.path("decisions/advice/A0002.md"), advice("A0002", "no", "done")).unwrap();

    let items = decide::items(&project).unwrap();
    // 会改变结果的建议，文件里写“已采纳”不算数；做完了的不改变结果的建议不再问。
    assert_eq!(items.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(), ["W", "Q1", "Q2", "F0001", "R0001", "A0001"]);
    assert!(items.iter().all(|item| item.ruling.is_none()));
    let first = items.iter().find(|item| item.id == "Q1").unwrap();
    assert_eq!((first.kind, first.title.as_str(), first.choices.len()), (Kind::Question, "Low depth.", 2));
    assert!(items.iter().find(|item| item.id == "Q2").unwrap().choices.is_empty());

    for item in &items {
        let decision = item.choices.first().map_or("the script's".to_string(), |choice| choice.key.clone());
        assert!(decide::record(&project, "terminal", &item.id, &decision, " ", "").is_err(), "没有名字不能决定");
        assert!(decide::record(&project, "terminal", &item.id, &decision, "auto", "").is_err());
        decide::record(&project, "terminal", &item.id, &decision, "Xu", "because").unwrap();
    }
    assert!(decide::record(&project, "terminal", "R0009", "keep", "Xu", "").is_err(), "没有的编号不能决定");
    assert!(decide::record(&project, "terminal", "R0001", "whatever", "Xu", "").is_err());
    let items = decide::items(&project).unwrap();
    assert_eq!(items.len(), 6);
    assert!(items.iter().all(|item| item.ruling.as_ref().is_some_and(|ruling| ruling.by == "Xu" && ruling.note == "because")));
    assert_eq!(items.iter().find(|item| item.id == "Q1").unwrap().decided(), Some("A"));
    assert_eq!(events::load(&project).iter().filter(|event| event.kind == "decide").count(), 6);
}

#[test]
fn a_contract_can_be_approved_only_when_it_is_complete_and_past_the_gate() {
    let dir = empty_dir("approve");
    let project = project(&dir);
    assert!(decide::draft(&project).unwrap().is_none(), "模板里的空契约不算草案");
    write_contract(&project);
    assert!(decide::draft(&project).unwrap().is_none(), "还没有评估值不值得重写");
    assert!(decide::approve(&project, "terminal", "Xu").is_err());

    fs::write(project.path("veriport/worth.json"), WEAK).unwrap();
    assert!(decide::draft(&project).unwrap().is_none(), "停在关口");
    assert!(decide::approve(&project, "terminal", "Xu").is_err());

    fs::write(project.path("veriport/worth.json"), STRONG).unwrap();
    let draft = decide::draft(&project).unwrap().unwrap();
    assert_eq!(draft.reference, "tool 1.2");
    assert!(!draft.facts.iter().any(|(name, _)| *name == "Looser than the default"), "模板的默认值不算宽松");
    assert!(draft.facts.iter().any(|(_, text)| text == "M1 read input"));
    assert!(decide::approve(&project, "terminal", "Xu").unwrap() > 0);
    assert_eq!(lock::load(&project).unwrap().contract.unwrap().approved_by, "Xu");
    assert!(decide::draft(&project).unwrap().is_none());
    assert!(decide::approve(&project, "terminal", "Xu").is_err(), "不能再批准一次");
}

#[test]
fn technical_handoffs_stay_on_the_timeline_without_waiving_decisions() {
    use rulings::{route_question, WorkKind};
    let p = project(&empty_dir("handoffs"));
    let queue = p.path(rulings::QUEUE);
    for question in ["Which quantity?", "Fix the staging error", "Supply the holdout"] {
        rulings::ask(&p, None, question, "", "").unwrap();
    }
    let original = fs::read_to_string(&queue).unwrap();
    route_question(&p, "Q2", Some(WorkKind::Engineering)).unwrap();
    route_question(&p, "Q3", Some(WorkKind::Evaluation)).unwrap();
    assert_eq!(fs::read_to_string(&queue).unwrap(), original);
    assert!(rulings::load(&p).is_empty());
    assert_eq!(report::summarize(&p).unwrap().pending_decisions, 1);
    assert!(decide::record(&p, "terminal", "Q2", "x", "researcher", "").is_err());
    assert_eq!(decide::items(&p).unwrap()[0].id, "Q1");
    assert_eq!(rulings::ask(&p, None, "Next decision", "", "").unwrap(), "Q4");
    route_question(&p, "Q2", None).unwrap();
    assert_eq!(decide::items(&p).unwrap().len(), 3);
    decide::record(&p, "terminal", "Q1", "x", "researcher", "").unwrap();
    assert!(route_question(&p, "Q1", Some(WorkKind::Engineering)).is_err());
    let text = fs::read_to_string(&queue).unwrap().replace("Supply the holdout", "A new question");
    fs::write(queue, text).unwrap();
    assert_eq!(decide::items(&p).unwrap().len(), 4);
    assert_eq!(report::summarize(&p).unwrap().pending_decisions, 3);
}

#[test]
fn questions_numbered_by_milestone_are_listed_counted_and_answered() {
    let dir = empty_dir("milestone-ids");
    let project = project(&dir);
    let queue = project.path("decisions/queue.md");
    let text = fs::read_to_string(&queue).unwrap()
        + "| Q1 | first | A. x. B. y | | 2026 |\n| QM3-1 | **Third.** Which one? | A. keep. B. change | | 2026 |\n| QM3-2 | fourth | | | 2026 |\n| QM10-1: note | fifth | | | 2026 |\n";
    fs::write(&queue, text).unwrap();
    assert_eq!(rulings::questions(&project), ["Q1", "QM3-1", "QM3-2", "QM10-1"]);

    let items = decide::items(&project).unwrap();
    assert_eq!(items.iter().map(|item| (item.id.as_str(), item.title.as_str())).collect::<Vec<_>>(), [("Q1", "first"), ("QM3-1", "Third."), ("QM3-2", "fourth"), ("QM10-1", "fifth")]);
    assert_eq!(items[1].choices.len(), 2);
    assert_eq!(report::summarize(&project).unwrap().pending_decisions, 4);

    for item in &items[..2] {
        decide::record(&project, "terminal", &item.id, &item.choices[1].key, "Xu", "").unwrap();
    }
    assert!(decide::record(&project, "terminal", "QM3-9", "x", "Xu", "").is_err(), "没有的编号不能决定");
    let decided: Vec<bool> = decide::items(&project).unwrap().iter().map(|item| item.ruling.is_some()).collect();
    assert_eq!(decided, [true, true, false, false]);
    let summary = report::summarize(&project).unwrap();
    assert_eq!((summary.pending_decisions, summary.decided_questions.len()), (2, 2));
}

#[test]
fn concurrent_inserts_never_share_an_answer_and_both_legacy_rows_are_visible(){
    let dir=empty_dir("duplicates");
    let p=project(&dir);
    write_contract(&p);
    let queue=p.path(rulings::QUEUE);
    fs::write(&queue,"| Q5 | Integrity of M10 |\n| Q5 | Review M1 rules |\n").unwrap();
    let items=decide::items(&p).unwrap();
    let related=items.iter().filter(|i|i.id=="Q5").collect::<Vec<_>>();
    assert_eq!(related.len(),2);
    assert!(related[0].title.contains("M10") && related[1].title.contains("M1 rules"));
    assert!(rulings::decide(&p,"Q5","yes","reviewer","").is_err());
    std::thread::scope(|s|{
        for n in 0..12{
            let p=&p;
            s.spawn(move||rulings::ask(p,(n%2==1).then_some("M1"),&format!("Question {n}"),"A. Yes | B. No","").unwrap());
        }
    });
    let ids=rulings::questions(&p);
    assert_eq!(ids.len(),14);
    assert!(ids.contains(&"Q11".into()) && ids.contains(&"QM1-6".into()));
    assert_eq!(rulings::duplicates(&p).len(),1);
    rulings::decide(&p,"Q6","yes","reviewer","").unwrap();
    assert!(rulings::load(&p).contains_key("Q6"));
    fs::write(&queue,fs::read_to_string(&queue).unwrap().replace("| Q6 |","| Q6 | changed ")).unwrap();
    assert!(!rulings::load(&p).contains_key("Q6"));
}

#[test]
fn settings_looser_than_the_default_are_listed_with_their_reasons() {
    let dir = empty_dir("relaxed");
    let project = project(&dir);
    write_contract(&project);
    fs::write(project.path("veriport/worth.json"), STRONG).unwrap();
    assert!(relaxed::list(&project).unwrap().is_empty());
    let path = project.path("veriport/contract.yaml");
    let original = fs::read_to_string(&path).unwrap();
    let edit = |setting: &str, line: &str| {
        let text: Vec<String> = fs::read_to_string(&path).unwrap().lines().map(|old| if old.trim_start().starts_with(setting) { line.to_string() } else { old.to_string() }).collect();
        fs::write(&path, text.join("\n") + "\n").unwrap();
    };
    edit("memory_ratio:", "  memory_ratio: 2.0   # the reference needs only 2 MB\n      # and the runtime alone takes as much");
    edit("time_ratio:", "  time_ratio: 0.25  # stricter than the default");
    let usual = original.lines().find(|line| line.trim_start().starts_with("max_untriaged:")).unwrap().replace(": 0", ": 3");
    edit("max_untriaged:", &usual);
    // The explanation in the template is not a reason for turning the check off.
    let off = original.lines().find(|line| line.trim_start().starts_with("require_science:")).unwrap().replace("true", "false");
    edit("require_science:", &off);
    let texts: Vec<String> = relaxed::list(&project).unwrap().iter().map(relaxed::Relaxed::text).collect();
    assert_eq!(
        texts,
        [
            "require_science: false (default true). no reason given",
            "max_untriaged: 3 (default 0). no reason given",
            "memory_ratio: 2 (default 1). the reference needs only 2 MB and the runtime alone takes as much",
        ]
    );
    // Deleting the line does not hide it.
    edit("require_science:", "");
    assert!(relaxed::list(&project).unwrap()[0].text().starts_with("require_science: not set (default true)"));

    // An agent cannot approve it, whatever name it gives. The researcher can, and sees the list first.
    assert!(decide::approve(&project, "main", "Xu").unwrap_err().to_string().contains("require_science"));
    assert!(!lock::is_locked(&project));
    let facts = decide::draft(&project).unwrap().unwrap().facts;
    let shown = &facts.iter().find(|(name, _)| *name == "Looser than the default").unwrap().1;
    assert!(shown.contains("require_science") && shown.contains("only 2 MB"), "{shown}");
    decide::approve(&project, "terminal", "Xu").unwrap();
    assert!(events::load(&project).iter().any(|event| event.kind == "approve" && event.detail.contains("require_science")));
    let summary = report::summarize(&project).unwrap();
    let report = report::render(&summary);
    let (top, _) = report.split_once("| Metric |").unwrap();
    assert!(top.contains("looser than VeriPort's default in 3 settings") && top.contains("only 2 MB"), "{top}");
    assert!(!summary.blockers.iter().any(|blocker| blocker.contains("looser")));
}
