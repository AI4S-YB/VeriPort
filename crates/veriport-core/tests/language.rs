//! Output language: English by default, Chinese on request, and a report language per project.

use std::fs;

use veriport_core::lang::{self, Lang};
use veriport_core::{events, findings, report, template, Project};

fn project(name: &str, request: &str) -> Project {
    let dir = std::env::temp_dir().join(format!("veriport-lang-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    template::init(&dir, request).unwrap();
    fs::write(
        dir.join("veriport/milestones.yaml"),
        "milestones:\n  - id: M1\n    title: read the index\n    oracle: index files\n    acceptance: m1\n",
    )
    .unwrap();
    Project::discover(&dir).unwrap()
}

fn has_han(text: &str) -> bool {
    text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
}

#[test]
fn everything_is_english_by_default() {
    let p = project("default", "rewrite bwa in Rust");
    findings::create(&p, "sorted output differs", findings::Class::Untriaged).unwrap();
    let summary = report::summarize(&p).unwrap();
    assert_eq!(summary.verdict.label(), "contract not approved");
    assert!(!summary.blockers.is_empty());
    let text = report::render(&summary);
    for expected in ["**Verdict: contract not approved**", "## Five-layer validation", "## Untriaged (1)", "## Issues in the reference software itself (0)"] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
    let said = [text, summary.blockers.join("\n"), events::actor_label("implementer").to_string(), events::actor_label("main").to_string()];
    for piece in &said {
        assert!(!has_han(piece), "Chinese text in English output:\n{piece}");
    }
}

#[test]
fn the_report_language_belongs_to_the_project() {
    // A project made from a Chinese request reports in Chinese; the terminal stays in the caller's language.
    let p = project("zh", "用 Rust 重写 bwa");
    assert_eq!(p.report_lang(), Lang::Zh);
    let summary = report::write(&p).unwrap();
    let file = fs::read_to_string(p.path("validation/REPORT.md")).unwrap();
    assert!(file.contains("**结论：契约尚未批准**"), "{file}");
    assert_eq!(summary.verdict.label(), "contract not approved");
    assert!(summary.blockers.iter().all(|blocker| !has_han(blocker)), "{:?}", summary.blockers);

    // The setting can be changed, and one report can be written in another language without changing it.
    p.set_report_lang(Lang::En).unwrap();
    report::write(&p).unwrap();
    let file = fs::read_to_string(p.path("validation/REPORT.md")).unwrap();
    assert!(file.contains("**Verdict: contract not approved**"), "{file}");
    report::write_in(&p, Lang::Zh).unwrap();
    assert!(fs::read_to_string(p.path("validation/REPORT.md")).unwrap().contains("**结论："));
    assert_eq!(p.report_lang(), Lang::En);

    // An English request gives an English report; the override on this thread is gone after `with`.
    assert_eq!(project("en", "rewrite bwa in Rust").report_lang(), Lang::En);
    assert_eq!(lang::with(Lang::Zh, lang::current), Lang::Zh);
    assert_eq!(lang::current(), Lang::En);
}
