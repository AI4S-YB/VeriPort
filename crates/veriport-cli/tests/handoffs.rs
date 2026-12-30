//! Command-line boundaries between research decisions, technical work and evidence batches.
use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};
use veriport_core::{branches, events, rulings, Project};

struct Lab(PathBuf);

impl Lab {
    fn new() -> Self {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let lab = Self(std::env::temp_dir().join(format!("vp-handoffs-{}-{nonce}", std::process::id())));
        fs::create_dir(&lab.0).unwrap();
        lab.run(&["init", "--request", "test"], 0);
        fs::write(
            lab.project().path("veriport/milestones.yaml"),
            "milestones:\n  - id: M1\n    title: First\n  - id: M2\n    title: Second\n  - id: M3\n    title: Third\n",
        )
        .unwrap();
        lab
    }

    fn project(&self) -> Project {
        Project { root: self.0.join("port") }
    }

    fn run(&self, args: &[&str], code: i32) -> String {
        self.at("port", args, code)
    }

    fn at(&self, dir: &str, args: &[&str], code: i32) -> String {
        let output = Command::new(env!("CARGO_BIN_EXE_veriport"))
            .arg("-C")
            .arg(self.0.join(dir))
            .args(args)
            .env("VERIPORT_HOME", self.0.join("home"))
            .env("VERIPORT_LANG", "en")
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap() + &String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{args:?}: {text}");
        text.trim().to_owned()
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn technical_events_do_not_consume_research_question_ids() {
    let lab = Lab::new();
    let p = lab.project();
    assert_eq!(lab.run(&["raise", "Which convention?", "--options", "A. Left B. Right"], 0), "Q1");
    let before = fs::read(p.path(rulings::QUEUE)).unwrap();
    lab.run(&["raise", "--kind", "engineering", "Repair the fixture", "--milestone", "M1", "--related", "F0001"], 0);
    lab.run(&["raise", "--kind", "evaluation", "Provision the evaluator"], 0);
    assert_eq!(before, fs::read(p.path(rulings::QUEUE)).unwrap());
    let recorded: Vec<_> =
        events::load(&p).into_iter().filter(|e| matches!(e.kind.as_str(), "engineering" | "evaluation")).collect();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].kind, "engineering");
    assert!(recorded[0].title.starts_with("[M1]"));
    assert_eq!(recorded[0].detail, "Repair the fixture\nF0001");
    assert_eq!(recorded[1].kind, "evaluation");
    assert_eq!(recorded[1].detail, "Provision the evaluator");
    assert_eq!(lab.run(&["raise", "--kind", "research", "Which units?"], 0), "Q2");
    assert_eq!(lab.run(&["raise", "--milestone", "M1", "Which scope?"], 0), "QM1-1");
    assert_eq!(rulings::questions(&p), ["Q1", "Q2", "QM1-1"]);
    assert!(rulings::load(&p).is_empty());
}

#[test]
fn a_branch_routes_its_handoffs_to_the_parent_milestone() {
    let lab = Lab::new();
    let p = lab.project();
    let branch = lab.0.join("branch");
    fs::create_dir_all(branch.join("veriport")).unwrap();
    fs::copy(p.path("veriport/guard.json"), branch.join("veriport/guard.json")).unwrap();
    let mark = serde_json::json!({"of": p.root, "milestone": "M1"});
    fs::write(branch.join(branches::MARK), mark.to_string()).unwrap();
    lab.at("branch", &["raise", "--kind", "engineering", "Check fixture path"], 0);
    lab.at("branch", &["raise", "--kind", "evaluation", "--milestone", "M2", "wrong owner"], 1);
    assert_eq!(lab.at("branch", &["raise", "--kind", "research", "Which definition?"], 0), "QM1-1");
    let log = events::load(&p);
    assert!(log.iter().any(|e| e.kind == "engineering" && e.title.starts_with("[M1]")));
    assert!(!log.iter().any(|e| e.kind == "evaluation"));
    assert_eq!(rulings::questions(&p), ["QM1-1"]);
    assert!(!branch.join(rulings::QUEUE).exists());
}

#[test]
fn invalid_handoffs_create_neither_events_nor_questions() {
    let lab = Lab::new();
    let p = lab.project();
    let old = events::load(&p);
    for kind in ["engineering", "evaluation"] {
        lab.run(&["raise", "--kind", kind, "   "], 1);
        lab.run(&["raise", "--kind", kind, "Build failed", "--options", "A. Retry B. Skip"], 1);
        lab.run(&["raise", "--kind", kind, "Missing step", "--milestone", "M99"], 1);
    }
    lab.run(&["raise", "--kind", "research", ""], 1);
    lab.run(&["raise", "--kind", "unknown", "Not an action"], 2);
    assert_eq!(events::load(&p), old);
    assert!(rulings::questions(&p).is_empty());
}

#[test]
fn control_selection_requires_an_explicit_primary_milestone() {
    let lab = Lab::new();
    assert!(lab.run(&["--version"], 0).contains(env!("CARGO_PKG_VERSION")));
    for command in [&["validate"][..], &["seal"], &["env", "preview"], &["env", "authorize", "review"]] {
        let help = lab.run(&[command, &["--help"]].concat(), 0);
        assert!(help.contains("--with-controls") && help.contains("--milestone"), "{help}");
        let error = lab.run(&[command, &["--with-controls", "M2,M3"]].concat(), 2);
        assert!(error.contains("--milestone"), "{error}");
    }
    for operation in ["development", "build", "eval", "submit", "capture", "hosted"] {
        let error = lab.run(&["env", "preview", "--for", operation, "--milestone", "M1", "--with-controls", "M2"], 1);
        assert!(error.contains("--with-controls requires --for validate"), "{error}");
    }
}

#[test]
fn preview_validation_and_sealing_share_the_same_comma_separated_selection() {
    let lab = Lab::new();
    let p = lab.project();
    let contract = p.path("veriport/contract.yaml");
    let draft = fs::read_to_string(&contract).unwrap().replacen("  name: \"\"", "  name: test", 1);
    fs::write(contract, draft).unwrap();
    fs::write(p.path("veriport/worth.json"), r#"{"maintenance":"abandoned","maintenance_evidence":"last commit 2010","efficiency":"low","efficiency_evidence":"measured 2 h","at":"2026-01-01T00:00:00+00:00"}"#).unwrap();
    lab.run(&["approve"], 0);
    fs::create_dir_all(p.path("tests/acceptance/cases")).unwrap();
    fs::create_dir_all(p.path("tests/fixtures/input")).unwrap();
    fs::write(p.path("tests/fixtures/input/a"), "1").unwrap();
    let prepare = |id: &str| {
        let path = format!("tests/acceptance/cases/{id}.yaml");
        fs::write(p.path(&format!("tests/oracle/{id}.txt")), "n 1\n").unwrap();
        fs::write(
            p.path(&path),
            format!(
                r#"cases:
- id: case-{id}
  milestone: {id}
  input: tests/fixtures/input
  run: cat
  outputs: [{{path: n.txt, oracle: tests/oracle/{id}.txt}}]
  science:
    - id: sign
      output: n.txt
      source: one minus zero
      expected: ["n 1"]
      mutations: [negate]
"#
            ),
        )
        .unwrap();
        lab.run(&["prepare", id, "--file", &path], 0);
    };
    prepare("M1");
    prepare("M2");
    let selected = &["--milestone", "M1", "--with-controls", "M2,M3"][..];
    let preview = &["env", "preview", "--for", "validate"][..];
    let before = fs::read(p.path("veriport/lock.json")).unwrap();
    for command in [preview, &["validate"], &["seal"]] {
        let error = lab.run(&[command, selected].concat(), 1);
        assert!(error.contains("prepare M3"), "{error}");
    }
    assert_eq!(fs::read(p.path("veriport/lock.json")).unwrap(), before);
    prepare("M3");
    // Pure science checks need no remote replay. Preview only calculates a transfer.
    lab.run(&["env", "configure", "windows-linux", "--execution", "preview-only"], 0);
    let transfer = lab.run(&[preview, selected].concat(), 0);
    let transfer: serde_json::Value = serde_json::from_str(&transfer).unwrap();
    assert_eq!(transfer["bytes"], 0);
    lab.run(&["env", "use", "local"], 0);
    let validated = lab.run(&[&["validate"], selected].concat(), 0);
    let audit: serde_json::Value = serde_json::from_str(&validated).unwrap();
    assert_eq!(audit["passed"].as_array().unwrap().len(), 3);
    lab.run(&[&["seal"], selected].concat(), 0);
    let locked = veriport_core::lock::load(&p).unwrap();
    assert_eq!(locked.control_only.into_iter().collect::<Vec<_>>(), ["M2", "M3"]);
}
