//! Capture and seal invariants exercised by the M9 / M10 regression.
use std::fs;
use veriport_core::{branches, effort, eval, eval::validation, evidence, lock, storage, template, Project};

fn fixture(name: &str) -> Project {
    let root = std::env::temp_dir()
        .join(format!("veriport-publish-{}-{name}", std::process::id()))
        .join("port");
    let _ = fs::remove_dir_all(&root);
    template::init(&root, "test").unwrap();
    let p = Project::discover(&root).unwrap();
    let contract = fs::read_to_string(p.path("veriport/contract.yaml")).unwrap();
    fs::write(
        p.path("veriport/contract.yaml"),
        contract.replacen("  name: \"\"", "  name: ref", 1),
    )
    .unwrap();
    fs::write(p.path("veriport/milestones.yaml"), "milestones:\n  - id: M1\n    title: First\n  - id: M2\n    title: Second\n  - id: M3\n    title: Third\n").unwrap();
    fs::create_dir_all(p.path("tests/fixtures/input")).unwrap();
    lock::approve(&p, "auto").unwrap();
    p
}

#[test]
fn a_sealed_path_cannot_be_recaptured_even_when_absent() {
    let p = fixture("absent");
    let dir = "tests/oracle/once";
    fs::create_dir_all(p.path(dir)).unwrap();
    fs::write(p.path(dir).join("RUN.json"), "{}").unwrap();
    lock::seal(&p).unwrap();
    fs::rename(p.path(dir), p.path("old")).unwrap();
    for rel in [
        dir,
        "tests\\oracle\\once",
        "tests/oracle/ONCE",
        "tests/oracle/once/sub",
        "tests/oracle/other/../once",
        "../other",
    ] {
        let err =
            eval::capture(&p.root, "tests/fixtures/input", rel, "echo hi", 0, true).unwrap_err();
        assert!(!err.to_string().contains("Cannot run"), "{err}");
    }
    assert!(!p.path(dir).exists());
    assert!(lock::seal(&p).is_err());
    assert!(lock::require_intact(&p).is_err());
    let preview = veriport_core::evidence::recover(&p, None, None, false).unwrap();
    assert_eq!(preview.len(), 1);
    assert!(preview[0].source.is_some() && !p.path(dir).exists());
    assert!(veriport_core::evidence::recover(&p, None, None, true).unwrap()[0].restored);
    assert!(lock::check(&p).unwrap().intact());
    fs::write(p.path(dir).join("RUN.json"), "broken").unwrap();
    assert!(veriport_core::evidence::recover(&p, None, None, true).unwrap()[0].restored);
    assert_eq!(
        fs::read_to_string(p.path(dir).join("RUN.json")).unwrap(),
        "{}"
    );
}

#[test]
fn milestone_seal_uses_only_the_finished_manifest() {
    use veriport_core::evidence::{prepare, seal};
    let p = fixture("scoped");
    fs::create_dir_all(p.path("tests/acceptance/cases")).unwrap();
    let first = "tests/acceptance/cases/a.yaml";
    let next = "tests/acceptance/cases/later.yaml";
    fs::write(p.path(first), "cases:\n- id: one\n  milestone: M1\n  input: tests/fixtures/input\n  run: cat\n  outputs: [{path: stdout.txt, oracle: tests/oracle/out}]\n").unwrap();
    fs::write(p.path(next), "cases: [").unwrap();
    fs::write(p.path("tests/fixtures/input/a"), "ok").unwrap();
    fs::write(p.path("tests/oracle/out"), "ok").unwrap();
    fs::write(p.path("tests/oracle/later"), "incomplete").unwrap();
    assert!(prepare(&p, "M2", &[first.into()]).is_err());
    prepare(&p, "M1", &[first.into()]).unwrap();
    fs::write(p.path("tests/oracle/out"), "changed").unwrap();
    assert!(seal(&p, "M1").is_err());
    assert!(lock::load(&p).unwrap().evidence.is_empty());
    fs::write(p.path("tests/oracle/out"), "ok").unwrap();
    let (added, _) = seal(&p, "M1").unwrap();
    assert!(added.iter().any(|s| s == first));
    assert!(!added.iter().any(|s| s.contains("later")));
    assert!(seal(&p, "M1").unwrap().0.is_empty());
    assert!(lock::load(&p).unwrap().milestones["M1"].contains("tests/fixtures/input/a"));
}

#[test]
fn sibling_script_is_sealed_and_staged_without_other_fixtures() {
    let p = fixture("shared-script");
    let case = "tests/acceptance/cases/shared.yaml";
    let helper = "tests/fixtures/normalize.sh";
    fs::create_dir_all(p.path("tests/acceptance/cases")).unwrap();
    fs::write(p.path("tests/acceptance/candidate.yaml"), "build: ''\nunit: ''\nbin: Cargo.toml\n").unwrap();
    fs::write(p.path("Cargo.toml"), "").unwrap();
    fs::write(p.path("tests/fixtures/input/a"), "b\na\nc\n").unwrap();
    fs::write(p.path("tests/fixtures/private.sh"), "exit 1\n").unwrap();
    eval::capture(
        &p.root,
        "tests/fixtures/input",
        "tests/oracle/shared",
        "sort {input}/a",
        0,
        false,
    ).unwrap();
    let declaration = r#"cases:
  - id: shared
    milestone: M1
    input: tests/fixtures/input
    run: "sh {input}/../normalize.sh {input}"
    outputs: [{path: stdout.txt, oracle: tests/oracle/shared/stdout.txt}]
    reference_run: tests/oracle/shared/RUN.json
    properties: [deterministic]
    metamorphic: [{transform: shuffle-lines, file: a, expect: same}]
"#;
    fs::write(p.path(case), declaration).unwrap();
    let prepare = || evidence::prepare(&p, "M1", &[case.to_owned()]);
    assert!(prepare().unwrap_err().to_string().contains("missing shared"));
    fs::write(p.path(helper), "test ! -e \"$1/../private.sh\" && sort \"$1/a\"\n").unwrap();
    for invalid in ["../normalize.sh", "sub/normalize.sh", ".hidden.sh", "$name.sh"] {
        fs::write(p.path(case), declaration.replace("normalize.sh", invalid)).unwrap();
        assert!(prepare().is_err());
    }
    fs::write(p.path(case), declaration).unwrap();
    prepare().unwrap();
    let options = eval::EvalOptions {
        evidence: p.root.clone(), candidate: p.root.clone(), include_holdout: false,
        sandbox: "none".into(), keep_work: false, skip: Default::default(),
    };
    assert!(eval::run(&options).unwrap_err().to_string().contains("unsealed shared"));
    let (added, _) = evidence::seal(&p, "M1").unwrap();
    assert!(added.iter().any(|s| s == helper));
    assert!(!added.iter().any(|s| s.ends_with("private.sh")));
    let outcome = eval::run(&options).unwrap();
    assert_eq!(outcome.cases_run, 1);
    assert!(outcome.results.iter().all(|r| r.passed), "{:?}", outcome.results);
    fs::write(p.path(helper), "exit 0\n").unwrap();
    assert!(eval::run(&options).unwrap_err().to_string().contains("changed shared"));
}

#[test]
fn rust_driver_comes_from_the_sealed_evidence_not_the_candidate_checkout() {
    let p = fixture("rust-driver");
    let case = "tests/acceptance/cases/driver.yaml";
    let helper = "tests/fixtures/tools/driver.rs";
    let candidate = p.root.parent().unwrap().join("separate project");
    for dir in ["tests/acceptance/cases", "tests/fixtures/tools"] {
        fs::create_dir_all(p.path(dir)).unwrap();
    }
    fs::create_dir_all(candidate.join("tests/fixtures/tools")).unwrap();
    fs::write(candidate.join(helper), "wrong driver\n").unwrap();
    fs::write(candidate.join("Cargo.toml"), "").unwrap();
    fs::write(p.path("tests/acceptance/candidate.yaml"), "build: ''\nunit: ''\nbin: Cargo.toml\n").unwrap();
    fs::write(p.path("tests/fixtures/input/a"), "sample\n").unwrap();
    fs::write(p.path(helper), "fn main() {}\n").unwrap();
    fs::write(p.path("tests/fixtures/tools/other.rs"), "unrelated").unwrap();
    fs::write(p.path("tests/oracle/out"), "fn main() {}\nsample\n").unwrap();
    let declaration = r#"cases:
  - id: driver
    milestone: M1
    input: tests/fixtures/input
    run: |-
      cat 'tests/fixtures/tools/driver.rs';
      cat {input}/a
    outputs: [{path: stdout.txt, oracle: tests/oracle/out}]
"#;
    for invalid in ["../driver.rs", ".secret/driver.rs", "$name.rs"] {
        fs::write(p.path(case), declaration.replace("driver.rs", invalid)).unwrap();
        assert!(evidence::prepare(&p, "M1", &[case.to_owned()]).is_err());
    }
    fs::write(p.path(case), declaration).unwrap();
    evidence::prepare(&p, "M1", &[case.to_owned()]).unwrap();
    let (added, _) = evidence::seal(&p, "M1").unwrap();
    assert!(added.iter().any(|s| s == helper));
    assert!(!added.iter().any(|s| s.ends_with("other.rs")));
    let options = eval::EvalOptions {
        evidence: p.root.clone(), candidate, include_holdout: false,
        sandbox: "none".into(), keep_work: false, skip: Default::default(),
    };
    let out = eval::run(&options).unwrap();
    assert_eq!(out.cases_run, 1);
    assert!(out.results.iter().all(|r| r.passed), "{:?}", out.results);
    fs::write(p.path(helper), "changed\n").unwrap();
    assert!(eval::run(&options).unwrap_err().to_string().contains("changed shared"));
}

#[test]
fn case_and_probe_keep_explicit_escaped_spaces_in_shell_paths() {
    use veriport_core::{checks, crosscheck};
    let p = fixture("spaced-paths");
    for folder in ["cases", "probes"] {
        fs::create_dir_all(p.path(&format!("tests/acceptance/{folder}"))).unwrap();
    }
    let case = "tests/acceptance/cases/spaces.yaml";
    let probe = "tests/acceptance/probes/spaces.yaml";
    fs::write(p.path("tests/acceptance/candidate.yaml"), "build: ''\nunit: ''\nbin: Cargo.toml\n").unwrap();
    fs::write(p.path("Cargo.toml"), "").unwrap();
    fs::write(p.path("tests/fixtures/input/a b"), "ok\n").unwrap();
    fs::write(p.path("tests/oracle/out"), "ok\n").unwrap();
    let source = r#"cases:
  - id: spaced
    milestone: M1
    input: tests/fixtures/input
    run: "cp {input}/a\ b {out}/c\ d && cat {out}/c\ d"
    outputs: [{path: stdout.txt, oracle: tests/oracle/out}]
"#;
    fs::write(p.path(case), source).unwrap();
    fs::write(p.path(probe), source.replace("cases:", "probes:").replace(", oracle: tests/oracle/out", "")).unwrap();
    let expected = r"cp {input}/a\ b {out}/c\ d && cat {out}/c\ d";
    assert_eq!(checks::load(&p.root).unwrap().cases[0].run, expected);
    assert_eq!(crosscheck::load(&p.root).unwrap()[0].run, expected);
    let outcome = eval::run(&eval::EvalOptions {
        evidence: p.root.clone(), candidate: p.root.clone(), include_holdout: false,
        sandbox: "none".into(), keep_work: false, skip: Default::default(),
    }).unwrap();
    assert!(outcome.results.iter().all(|r| r.passed), "{:?}", outcome.results);
    let list = r#"cases:
  - id: explicit
    milestone: M1
    input: tests/fixtures/input
    run: "cat {input}/a\ b"
    outputs: [{path: stdout.txt, oracle: tests/oracle/out}]
  - id: separate
    milestone: M1
    input: tests/fixtures/input
    run: "cat {input}/a b"
    outputs: [{path: stdout.txt, oracle: tests/oracle/out}]
  - id: escaped
    milestone: M1
    input: tests/fixtures/input
    run: "cat {input}/a\\ b"
    outputs: [{path: stdout.txt, oracle: tests/oracle/out}]
  - id: block
    milestone: M1
    input: tests/fixtures/input
    run: |-
      cat {input}/a\ b
    outputs: [{path: stdout.txt, oracle: tests/oracle/out}]
"#;
    fs::write(p.path(case), list).unwrap();
    let cases = checks::load(&p.root).unwrap().cases;
    assert_eq!(cases[1].run, "cat {input}/a b");
    for index in [0, 2, 3] {
        assert_eq!(cases[index].run, r"cat {input}/a\ b");
    }
}

// The first milestone has a passing control. The reference's recorded
// discrepancy can only be exposed by a different milestone's API.
const FIRST: &str = "tests/acceptance/cases/first.yaml";
const CONTROL: &str = "tests/acceptance/cases/control.yaml";
const EXTRA: &str = "tests/acceptance/cases/extra.yaml";
const SHARED: &str = "tests/fixtures/input/n";
const RESULT: &str = "tests/oracle/two.txt";

fn scientific_fixture(name: &str) -> Project {
    let p = fixture(name);
    fs::create_dir_all(p.path("tests/acceptance/cases")).unwrap();
    fs::create_dir_all(p.path("decisions/reference")).unwrap();
    fs::write(p.path("decisions/reference/R0001.md"), "---\nid: R0001\ntitle: sign error\nkind: inconsistency\naffects_results: yes\nhandling: reproduced\nevidence: ref.py:2\nimpact: sign\n---\n").unwrap();
    fs::write(p.path(SHARED), "1").unwrap();
    for (id, milestone, path, value, issues) in [
        ("one", "M1", FIRST, 1, ""),
        ("two", "M2", CONTROL, -1, "R0001"),
    ] {
        fs::write(p.path(&format!("tests/oracle/{id}.txt")), format!("n {value}\n")).unwrap();
        fs::write(p.path(path), format!(r#"cases:
- id: {id}
  milestone: {milestone}
  input: tests/fixtures/input
  run: cat
  outputs: [{{path: n.txt, oracle: tests/oracle/{id}.txt}}]
  science:
    - id: sign
      output: n.txt
      source: one minus zero
      expected: ["n 1"]
      mutations: [negate]
      issues: [{issues}]
"#)).unwrap();
    }
    p
}

#[test]
fn controls_are_verified_together_and_owned_separately() {
    let p = scientific_fixture("combined");
    let group = ["M1".into(), "M2".into()];
    assert_eq!(branches::plan(&p, 3).unwrap().prepare, ["M1", "M2"]);
    evidence::prepare(&p, "M1", &[FIRST.into()]).unwrap();
    let plan = branches::plan(&p, 3).unwrap();
    assert_eq!(plan.review, ["M1"]);
    assert!(plan.prepare.is_empty());
    fs::write(p.path(EXTRA), "cases: [unfinished").unwrap();
    fs::write(p.path("tests/oracle/unrelated.txt"), "in progress").unwrap();
    assert!(evidence::seal_many(&p, &[]).is_err());
    assert!(evidence::seal_many(&p, &["M1".into(), "M1".into()]).is_err());
    assert!(evidence::seal_many(&p, &group).is_err());
    assert!(evidence::suggest_controls(&p, "M1").unwrap().is_empty());
    evidence::prepare(&p, "M2", &[CONTROL.into()]).unwrap();
    assert_eq!(evidence::suggest_controls(&p, "M1").unwrap(), ["M2"]);
    assert!(evidence::seal(&p, "M1").is_err()); // a handoff alone never grants coverage
    assert_eq!(validation::declarations_many(&p, &group).unwrap(), [CONTROL, FIRST]);
    let audit = validation::inspect_prepared(&p, &group).unwrap();
    assert!(audit.conflicts.is_empty(), "{audit:?}");
    assert_eq!((audit.passed.len(), audit.reference_alerts.len()), (1, 1));
    assert!(lock::load(&p).unwrap().evidence.is_empty());
    let (added, survey) = evidence::seal_many(&p, &group).unwrap();
    assert_eq!(survey.relations.reference_alerts, audit.reference_alerts);
    let locked = lock::load(&p).unwrap();
    assert!(locked.milestones["M1"].contains(FIRST) && !locked.milestones["M1"].contains(RESULT));
    assert!(locked.milestones["M2"].contains(RESULT) && !locked.milestones["M2"].contains(FIRST));
    assert!(locked.milestones.values().all(|owned| owned.contains(SHARED)));
    assert_eq!(added.iter().filter(|path| *path == SHARED).count(), 1);
    assert!(!locked.evidence.contains_key(EXTRA));
    assert!(!locked.evidence.contains_key("tests/oracle/unrelated.txt"));
    assert!(locked.control_only.contains("M2") && !locked.control_only.contains("M1"));
    let plan = branches::plan(&p, 3).unwrap();
    assert!(plan.review.is_empty());
    assert_eq!(plan.prepare, ["M2"]);
    assert!(evidence::seal_many(&p, &group).unwrap().0.is_empty());
    assert!(evidence::suggest_controls(&p, "M1").unwrap().is_empty());
    assert!(evidence::seal(&p, "M2").unwrap().0.is_empty());
    assert!(lock::load(&p).unwrap().control_only.contains("M2"));

    // Only new primary case declarations finish the preparation step.
    fs::write(p.path(EXTRA), "cases:\n- id: extra\n  milestone: M2\n  input: tests/fixtures/input\n  run: cat\n  outputs: [{path: n.txt, oracle: tests/oracle/two.txt}]\n").unwrap();
    evidence::prepare(&p, "M2", &[EXTRA.into()]).unwrap();
    evidence::seal(&p, "M2").unwrap();
    assert!(lock::load(&p).unwrap().control_only.is_empty());
    assert!(branches::plan(&p, 3).unwrap().prepare.is_empty());
    evidence::prepare(&p, "M2", &[CONTROL.into()]).unwrap();
    evidence::seal_many(&p, &group).unwrap();
    assert!(lock::load(&p).unwrap().control_only.is_empty());
}

#[test]
fn active_stale_or_invalid_controls_never_publish_the_primary() {
    let p = scientific_fixture("control-guards");
    let group = ["M1".into(), "M2".into()];
    let before = fs::read(p.path("veriport/lock.json")).unwrap();
    let refused = || {
        assert!(validation::inspect_prepared(&p, &group).is_err());
        assert!(evidence::seal_many(&p, &group).is_err());
        assert!(evidence::suggest_controls(&p, "M1").unwrap().is_empty());
        assert_eq!(fs::read(p.path("veriport/lock.json")).unwrap(), before);
    };
    effort::validation_hook(&p, "prepare M2", "running", false).unwrap();
    evidence::prepare(&p, "M1", &[FIRST.into()]).unwrap();
    evidence::prepare(&p, "M2", &[CONTROL.into()]).unwrap();
    refused();
    effort::validation_hook(&p, "prepare M2", "running", true).unwrap();
    fs::write(p.path(RESULT), "n 1\n").unwrap();
    refused();
    evidence::prepare(&p, "M2", &[CONTROL.into()]).unwrap();
    // This handoff is fresh, but the control does not expose the issue.
    assert!(evidence::suggest_controls(&p, "M1").unwrap().is_empty());
    assert!(!validation::inspect_prepared(&p, &group).unwrap().conflicts.is_empty());
    assert!(evidence::seal_many(&p, &group).is_err());
    assert_eq!(fs::read(p.path("veriport/lock.json")).unwrap(), before);
    fs::remove_file(p.path(RESULT)).unwrap();
    refused();
}

#[test]
fn extra_handoffs_must_contain_only_public_scientific_cases() {
    let p = scientific_fixture("controls-only");
    let group = ["M1".into(), "M2".into()];
    evidence::prepare(&p, "M1", &[FIRST.into()]).unwrap();
    let extra = "cases:\n- id: extra\n  milestone: M2\n  input: tests/fixtures/input\n  run: cat\n  outputs: [{path: n.txt, oracle: tests/oracle/two.txt}]\n";
    let probe = "tests/acceptance/probes/probe.yaml";
    fs::create_dir_all(p.path("tests/acceptance/probes")).unwrap();
    for (file, text) in [
        (probe, extra.replace("cases:", "probes:").replace(", oracle: tests/oracle/two.txt", "")),
        (EXTRA, extra.into()),
        (EXTRA, extra.replace("tests/fixtures/input", "holdout/private")),
    ] {
        fs::write(p.path(file), text).unwrap();
        evidence::prepare(&p, "M2", &[CONTROL.into(), file.into()]).unwrap();
        assert!(validation::declarations_many(&p, &group).is_err());
        assert!(evidence::seal_many(&p, &group).is_err());
        assert!(evidence::suggest_controls(&p, "M1").unwrap().is_empty());
    }
    // Duplicate case IDs across two individually valid handoffs.
    let control = fs::read_to_string(p.path(CONTROL)).unwrap();
    fs::write(p.path(CONTROL), control.replace("id: two", "id: one")).unwrap();
    evidence::prepare(&p, "M2", &[CONTROL.into()]).unwrap();
    assert!(evidence::suggest_controls(&p, "M1").unwrap().is_empty());
    assert!(evidence::seal_many(&p, &group).is_err());
    assert!(lock::load(&p).unwrap().evidence.is_empty());
}

#[test]
fn writer_ownership_and_missing_lock_fail_closed() {
    let p = fixture("owner");
    let before = fs::read(p.path("veriport/lock.json")).unwrap();
    let owner = p.path("veriport/.publisher.busy");
    fs::write(&owner, "other-os@other-host").unwrap();
    assert!(lock::seal(&p).is_err());
    assert_eq!(before, fs::read(p.path("veriport/lock.json")).unwrap());
    fs::write(owner, storage::publisher()).unwrap();
    fs::remove_file(p.path("veriport/lock.json")).unwrap();
    assert!(lock::load(&p).is_err());
    assert!(lock::seal(&p).is_err());
}

#[test]
fn only_the_assigned_validator_can_finish_its_lease() {
    let p = fixture("lease");
    assert!(effort::validation_hook(&p, "M3", "later", false).is_err());
    effort::validation_hook(&p, "prepare M1", "one", false).unwrap();
    assert!(effort::validation_hook(&p, "prepare M2", "two", false).is_err());
    effort::validation_hook(&p, "prepare M1", "two", true).unwrap();
    assert!(lock::seal(&p).is_err());
    effort::validation_hook(&p, "prepare M1", "one", true).unwrap();
    lock::seal(&p).unwrap();
}

#[test]
#[cfg(unix)]
fn unfinished_outputs_are_invisible_and_cannot_be_sealed() {
    let p = fixture("busy");
    let root = p.root.clone();
    let worker = std::thread::spawn(move || {
        eval::capture(
            &root,
            "tests/fixtures/input",
            "tests/oracle/m10",
            "echo first; touch running; while [ ! -f proceed ]; do sleep .01; done; echo last",
            0,
            false,
        )
    });
    for _ in 0..500 {
        if p.path("running").exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let running = p.path("running").exists();
    let exposed = p.path("tests/oracle/m10").exists();
    let sealed = lock::seal(&p);
    fs::write(p.path("proceed"), "").unwrap();
    worker.join().unwrap().unwrap();
    assert!(running && !exposed && sealed.is_err());
    assert_eq!(
        fs::read_to_string(p.path("tests/oracle/m10/stdout.txt")).unwrap(),
        "first\nlast\n"
    );
    assert!(lock::seal(&p)
        .unwrap()
        .contains(&"tests/oracle/m10/RUN.json".into()));
    lock::require_intact(&p).unwrap();
}

#[test]
fn unreadable_or_future_locks_never_authorize_new_evidence() {
    let p = fixture("corrupt-lock");
    let path = p.path("veriport/lock.json");
    let original = fs::read_to_string(&path).unwrap();
    let future = original.replacen("\"version\": 1", "\"version\": 7", 1);
    let truncated = r#"{"version":1,"contract":null,"evidence":{}}"#;
    for broken in ["{}", "{", truncated, &future] {
        fs::write(&path, broken).unwrap();
        assert!(lock::load(&p).is_err());
        assert!(lock::is_locked(&p));
        assert!(lock::seal(&p).is_err());
        assert!(lock::relock(&p, "test").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    }
}

#[test]
fn two_assessments_with_identical_times_never_replace_history() {
    use veriport_core::attest;
    let p = fixture("proof-collision");
    let mut body = attest::Body {
        evaluated_at: "2026-01-01T00:00:00Z".to_owned(),
        candidate: "7".repeat(64),
        version: 1,
        ..Default::default()
    };
    let first = attest::save(&p, &attest::sign(&body, None).unwrap()).unwrap();
    let original = fs::read(&first).unwrap();
    body.version = 2;
    let second = attest::save(&p, &attest::sign(&body, None).unwrap()).unwrap();
    assert_ne!(first, second);
    assert_eq!(fs::read(first).unwrap(), original);
    assert_eq!(attest::load_all(&p).unwrap().0.len(), 2);
}
