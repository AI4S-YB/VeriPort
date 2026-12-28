//! Capture and seal invariants exercised by the M9 / M10 regression.
use std::fs;
use veriport_core::{effort, eval, lock, storage, template, Project};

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
