use std::{fs, path::Path};
use veriport_core::{
    attest, checks,
    eval::{self, Layer},
    findings, lock, refissue, report, rulings, sources, steady, template, Project,
};

fn write(root: &Path, path: &str, contents: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, contents).unwrap();
}

const CASE: &str = include_str!("../../../examples/science/sign/case.yaml");

/// The example without its quotation.
fn bare() -> String {
    let (start, end) = (CASE.find("        basis:").unwrap(), CASE.find("        source:").unwrap());
    format!("{}{}", &CASE[..start], &CASE[end..])
}

#[test]
fn invalid_controls_never_count_as_verified() {
    let dir = std::env::temp_dir().join(format!("veriport-control-{}", std::process::id()));
    let parse = |yaml: &str| {
        write(&dir, "tests/acceptance/cases/calibration.yaml", yaml);
        checks::load(&dir)
    };
    assert!(parse(CASE).is_ok() && parse(&bare()).is_ok());
    for (from, to) in [
        ("mutations:", "tolerance: 1000\n        mutations:"),
        ("down -7", "up -7"),
        ("up 3", "up NaN"),
        ("up 3", "up inf"),
        ("negate, offset-one", "wrong"),
        ("negate, offset-one", "negate, negate"),
        ("tests/fixtures/", "holdout/"),
        ("tests/oracle/", "holdout/"),
        ("output: delta.txt", "output: unknown"),
        ("expected:", "typo:"),
        ("[negate, offset-one, scale-1000]", "[]"),
        ("expected:", "issues: [F0001]\n        expected:"),
        ("expected:", "issues: [R0001]\n        leaves_out: [R0001]\n        expected:"),
        ("expected:", "basis: { file: specs/01.md, quote: treated }\n        expected:"),
        ("expected:", "basis: { file: references/README.md, quote: ' ' }\n        expected:"),
    ] {
        assert!(parse(&bare().replace(from, to)).is_err(), "{to}");
    }
}

const README: &str = "# effect\n\n`delta` is the effect, treated\nminus control.\n";

/// A project whose reference reverses the documented subtraction, with that
/// recorded as an issue, as a real run on such a script left it.
fn recorded_defect(name: &str) -> (std::path::PathBuf, Project) {
    let base = std::env::temp_dir().join(format!("veriport-{name}-{}-{}", std::process::id(), chrono::Utc::now().timestamp_micros()));
    let root = base.join("demo");
    template::init(&root, "rewrite legacy.sh in Rust").unwrap();
    let p = Project::discover(&root).unwrap();
    let contract = fs::read_to_string(p.path("veriport/contract.yaml")).unwrap();
    write(&root, "veriport/contract.yaml", &contract.replace("require_science: false", "require_science: true").replacen("  name: \"\"", "  name: sign", 1));
    write(&root, "veriport/milestones.yaml", "milestones:\n  - id: M1\n    title: Direction\n");
    lock::approve(&p, "auto").unwrap();
    write(&root, "references/upstream/README.md", README);
    write(&root, "tests/fixtures/direction/counts.txt", include_str!("../../../examples/science/sign/counts.txt"));
    write(&root, "legacy.sh", include_str!("../../../examples/science/sign/legacy.sh"));
    let bin = if cfg!(windows) { "port.exe" } else { "port" };
    write(&root, "tests/acceptance/candidate.yaml", &format!("sources: ['src/**']\nbuild: 'rustc src/port.rs -o {bin}'\nunit: ''\nbin: {bin}\n"));
    write(&root, "src/port.rs", include_str!("../../../examples/science/sign/port.rs"));
    eval::capture(&p.root, "tests/fixtures/direction", "tests/oracle/direction", "sh legacy.sh {input} {out}", 0, false).unwrap();
    issue(&p, "inconsistency", "yes");
    (base, p)
}

fn issue(p: &Project, kind: &str, affects_results: &str) {
    let new = refissue::New {
        title: "delta is reversed",
        kind,
        evidence: "legacy.sh:4",
        impact: "every row",
        affects_results,
        handling: "reproduced",
        related: "",
        found_by: "profiler",
    };
    refissue::create(p, &new).unwrap();
}

const CASES: &str = "tests/acceptance/cases/calibration.yaml";
const WRONG: &str = "[\"up -3\", \"down 7\", \"flat 0\"]";
const RIGHT: &str = "[\"up 3\", \"down -7\", \"flat 0\"]";

fn declare(p: &Project, expected: &str, extra: &str) -> eval::validation::Audit {
    write(&p.root, CASES, &bare().replace(RIGHT, expected).replace("        expected:", &format!("{extra}        expected:")));
    eval::validation::inspect(p, &[CASES.into()]).unwrap()
}

#[test]
fn a_control_that_repeats_a_recorded_error_is_not_sealed() {
    let (base, p) = recorded_defect("circular");
    // The reference passes, although the issue says that it is wrong.
    let audit = declare(&p, WRONG, "");
    assert_eq!(audit.passed.len(), 1);
    assert!(audit.conflicts.len() == 1 && audit.conflicts[0].contains("R0001"), "{:?}", audit.conflicts);
    assert!(steady::seal(&p).is_err());
    assert!(lock::load(&p).unwrap().evidence.is_empty());
    // Naming the issue does not help while the values are wrong.
    assert_eq!(declare(&p, WRONG, "        issues: [R0001]\n").conflicts.len(), 1);
    // The documentation contradicts it, so an agent cannot call it untestable.
    let waved = declare(&p, WRONG, "        leaves_out: [R0001]\n").conflicts;
    assert!(waved.len() == 1 && waved[0].contains("leaves_out"), "{waved:?}");
    // The researcher can. An unknown issue is refused.
    rulings::decide(&p, "R0001", "keep", "Xu", "").unwrap();
    assert!(declare(&p, WRONG, "        leaves_out: [R0001]\n").conflicts.is_empty());
    fs::remove_file(p.path(rulings::RULINGS)).unwrap();
    assert_eq!(declare(&p, RIGHT, "        issues: [R0001, R0009]\n").conflicts.len(), 1);

    // The documented values expose the issue, whatever line breaks the quote has.
    let basis = "        issues: [R0001]\n        basis: { file: references/upstream/README.md, quote: 'treated minus control' }\n";
    let audit = declare(&p, RIGHT, basis);
    assert!(audit.conflicts.is_empty() && audit.unverified.is_empty(), "{audit:?}");
    assert_eq!(audit.reference_alerts.len(), 1);
    assert_eq!(declare(&p, RIGHT, "").unverified.len(), 1);
    // A comment in the program is no definition of what the program should do.
    write(&p.root, "references/upstream/legacy.sh", "#!/bin/sh\n# treated minus control\n");
    let own = declare(&p, WRONG, &basis.replace("README.md", "legacy.sh").replace("issues: [R0001]", "leaves_out: []")).conflicts;
    assert!(own.iter().any(|c| c.contains("program source")), "{own:?}");
    // A quote that is not there, and a derivation from the specs.
    assert_eq!(declare(&p, RIGHT, &basis.replace("treated minus", "control minus")).conflicts.len(), 1);
    write(&p.root, CASES, &bare().replace("Study definition", "Derivation in specs/03.md"));
    assert_eq!(eval::validation::inspect(&p, &[CASES.into()]).unwrap().conflicts.len(), 1);
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn issues_that_do_not_dispute_results_ask_for_nothing() {
    let (base, p) = recorded_defect("harmless");
    fs::remove_file(p.path("decisions/reference/R0001.md")).unwrap();
    issue(&p, "fragile", "yes");
    issue(&p, "bug", "no");
    assert!(declare(&p, WRONG, "").conflicts.is_empty());
    // A bug may be out of reach of a numeric table, a contradicted definition is not.
    issue(&p, "bug", "yes");
    assert_eq!(declare(&p, WRONG, "").conflicts.len(), 1);
    assert!(declare(&p, WRONG, "        leaves_out: [R0003]\n").conflicts.is_empty());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn a_reproduced_error_waits_for_the_researcher_and_a_pass_does_not_hide_it() {
    let (base, p) = recorded_defect("inherited");
    let results = |p: &Project| {
        let signed = attest::evaluate_local(p, "none", false).unwrap();
        attest::save(p, &signed).unwrap();
        signed.body().unwrap().outcome
    };
    declare(&p, RIGHT, "        issues: [R0001]\n        basis: { file: references/upstream/README.md, quote: 'treated minus control' }\n");
    steady::seal(&p).unwrap();
    let outcome = results(&p);
    let science = |outcome: &eval::EvalOutcome| outcome.results.iter().find(|r| r.layer == Layer::Science).unwrap().clone();
    assert!(!science(&outcome).passed && science(&outcome).inherited());
    let summary = report::summarize(&p).unwrap();
    assert!(summary.unexposed_issues.is_empty());
    assert!(report::render(&summary).contains("README.md: \"treated minus control\""));
    let waiting = |s: &report::Summary| s.blockers.iter().any(|b| b.contains("Awaiting") && b.contains("R0001"));
    assert!(waiting(&summary) && !summary.blockers.iter().any(|b| b.contains("Candidate failed")), "{:?}", summary.blockers);
    // The issue is on record. A finding would ask the same question twice.
    assert!(findings::sync_from_eval(&p, &outcome).unwrap().created.is_empty());
    rulings::decide(&p, "R0001", "fix", "Xu", "").unwrap();
    let summary = report::summarize(&p).unwrap();
    assert!(!waiting(&summary) && summary.blockers.iter().any(|b| b.contains("decided to fix R0001")), "{:?}", summary.blockers);
    rulings::decide(&p, "R0001", "keep", "Xu", "published values depend on it").unwrap();
    let summary = report::summarize(&p).unwrap();
    assert!(!summary.blockers.iter().any(|b| b.contains("R0001") || b.contains("scientific")), "{:?}", summary.blockers);
    let accepted = &summary.evaluation.as_ref().unwrap().judged.accepted;
    assert!(accepted.len() == 1 && accepted[0].waiver.finding == "R0001");
    // It is accepted, not passed.
    assert!(summary.science_text().contains("candidate 0/1"), "{}", summary.science_text());

    // Another wrong value is a mistake of the port.
    let port = fs::read_to_string(p.path("src/port.rs")).unwrap();
    write(&p.root, "src/port.rs", &port.replace("control - treated", "control - treated + 1"));
    let other = results(&p);
    assert!(!science(&other).inherited());
    // The ruling to keep the reference's error does not excuse it.
    assert!(report::summarize(&p).unwrap().blockers.iter().any(|b| b.contains("Candidate failed 1 scientific")));
    assert!(!findings::sync_from_eval(&p, &other).unwrap().created.is_empty());
    fs::remove_dir_all(base).unwrap();

    // A control sealed before the issue was recorded: the report must not let the pass stand alone.
    let (base, p) = recorded_defect("late");
    let record = fs::read_to_string(p.path("decisions/reference/R0001.md")).unwrap();
    fs::remove_file(p.path("decisions/reference/R0001.md")).unwrap();
    declare(&p, WRONG, "");
    steady::seal(&p).unwrap();
    assert!(science(&results(&p)).passed);
    write(&p.root, "decisions/reference/R0001.md", &record);
    let summary = report::summarize(&p).unwrap();
    assert!(summary.science_text().contains("R0001"), "{}", summary.science_text());
    assert!(summary.blockers.iter().any(|b| b.contains("not exposed") && b.contains("R0001")), "{:?}", summary.blockers);
    // Nor does it count, because nothing says where its values come from.
    assert!(summary.science_text().contains("reference 0/1") && summary.science_text().contains("correctness unknown"), "{}", summary.science_text());
    assert!(summary.blockers.iter().any(|b| b.contains("quotes an original definition")), "{:?}", summary.blockers);
    // Switching the requirement off does not make the contradiction disappear.
    let contract = fs::read_to_string(p.path("veriport/contract.yaml")).unwrap();
    write(&p.root, "veriport/contract.yaml", &contract.replace("require_science: true", "require_science: false"));
    lock::relock(&p, "Xu").unwrap();
    results(&p);
    let summary = report::summarize(&p).unwrap();
    assert!(summary.blockers.iter().any(|b| b.contains("not exposed") && b.contains("R0001")), "{:?}", summary.blockers);
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn documentation_next_to_the_program_must_be_collected() {
    let base = std::env::temp_dir().join(format!("veriport-sources-{}-{}", std::process::id(), chrono::Utc::now().timestamp_micros()));
    let root = base.join("tool/scripts/demo-rs");
    template::init(&root, "rewrite legacy.sh in Rust").unwrap();
    let p = Project::discover(&root).unwrap();
    let contract = fs::read_to_string(p.path("veriport/contract.yaml")).unwrap();
    write(&root, "veriport/contract.yaml", &contract.replacen("  name: \"\"", "  name: sign", 1));
    write(&root, "veriport/milestones.yaml", "milestones:\n  - id: M1\n    title: Direction\n");
    let scripts = base.join("tool/scripts");
    write(&scripts, "legacy.sh", "#!/bin/sh\necho 1\n");
    write(&scripts, "README.md", README);
    write(&scripts, "docs/methods.txt", "treated minus control");
    write(&scripts, "legacy.pdf", "manual");
    write(&scripts, "data.txt", "1 2 3");
    write(&scripts, "LICENSE.md", "MIT");
    write(&scripts, "other/README.md", "another tool");
    let missing = || -> Vec<String> {
        let root = fs::canonicalize(&scripts).unwrap();
        sources::uncollected(&p).unwrap().iter().map(|path| path.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/")).collect()
    };
    // Nothing shows yet that the program came from here.
    assert!(missing().is_empty());
    write(&root, "references/upstream/legacy.sh", "#!/bin/sh\necho 1\n");
    assert_eq!(missing(), ["README.md", "docs/methods.txt", "legacy.pdf"]);
    let refused = lock::approve(&p, "auto").unwrap_err().to_string();
    assert!(refused.contains("README.md") && !lock::is_locked(&p), "{refused}");
    // An edited copy is not the original. Any name will do for a faithful one.
    write(&root, "references/upstream/README.md", "delta is control minus treated");
    write(&root, "references/papers/notes.txt", "treated minus control");
    write(&root, "references/upstream/legacy.pdf", "manual");
    assert_eq!(missing(), ["README.md"]);
    write(&root, "references/upstream/README.md", README);
    lock::approve(&p, "auto").unwrap();
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn evidence_too_large_to_submit_is_not_sealed() {
    let (base, p) = recorded_defect("large");
    let file = "tests/fixtures/direction/large.tsv";
    // Sparse, so that the test does not write 300 MB.
    fs::File::create(p.path(file)).unwrap().set_len(300 << 20).unwrap();
    let refused = steady::seal(&p).unwrap_err().to_string();
    assert!(refused.contains(file) && refused.contains("240 MiB"), "{refused}");
    assert!(lock::load(&p).unwrap().evidence.is_empty());
    fs::File::create(p.path(file)).unwrap().set_len(1 << 20).unwrap();
    assert!(!steady::seal(&p).unwrap().0.is_empty());
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn sign_demo() {
    let base = std::env::temp_dir().join(format!(
        "veriport-sign-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    let root = base.join("demo");
    template::init(&root, "Scientific control demo").unwrap();
    let p = Project::discover(&root).unwrap();
    let contract = fs::read_to_string(p.path("veriport/contract.yaml")).unwrap();
    write(
        &root,
        "veriport/contract.yaml",
        &contract
            .replace("require_science: false", "require_science: true")
            .replacen("  name: \"\"", "  name: sign", 1),
    );
    write(
        &root,
        "veriport/milestones.yaml",
        "milestones:\n  - id: M1\n    title: Direction\n",
    );
    let key = base.join("sign.key");
    let public = attest::keygen(&key).unwrap();
    write(
        &root,
        "veriport/evaluator.yaml",
        &format!("public_keys: ['{public}']\n"),
    );
    lock::approve(&p, "auto").unwrap();
    let missing = report::summarize(&p).unwrap();
    assert!(missing
        .blockers
        .iter()
        .any(|s| s.contains("independent scientific check")));
    assert_eq!(missing.science_text(), "Scientific checks unverified");
    write(
        &root,
        "tests/fixtures/direction/counts.txt",
        include_str!("../../../examples/science/sign/counts.txt"),
    );
    write(
        &root,
        "legacy.sh",
        include_str!("../../../examples/science/sign/legacy.sh"),
    );
    write(&root, "tests/acceptance/cases/calibration.yaml", CASE);
    write(&root, "references/definition.md", include_str!("../../../examples/science/sign/definition.md"));
    let bin = if cfg!(windows) { "port.exe" } else { "port" };
    write(
        &root,
        "tests/acceptance/candidate.yaml",
        &format!(
            "sources: ['src/**']\nbuild: 'rustc src/port.rs -o {bin}'\nunit: ''\nbin: {bin}\n"
        ),
    );
    let source = include_str!("../../../examples/science/sign/port.rs");
    write(&root, "src/port.rs", source);
    eval::capture(
        &p.root,
        "tests/fixtures/direction",
        "tests/oracle/direction",
        "sh legacy.sh {input} {out}",
        0,
        false,
    )
    .unwrap();
    let (_, survey) = steady::seal(&p).unwrap();
    assert_eq!(survey.relations.reference_alerts.len(), 1);
    let run = |corrected: bool| {
        let submission = attest::pack_submission(&p, &["src/**".into()]).unwrap();
        let signed =
            attest::evaluate_submission(&base.join("evaluator"), &submission, &key, "none")
                .unwrap();
        assert_eq!(
            signed.trust(std::slice::from_ref(&public)).unwrap(),
            attest::Trust::Independent
        );
        let outcome = signed.body().unwrap().outcome;
        assert!(outcome.build_ok, "{:?}", outcome.failed());
        assert_eq!(
            outcome.tally(Layer::Differential),
            (usize::from(!corrected), 1)
        );
        assert_eq!(outcome.tally(Layer::Science), (usize::from(corrected), 1));
        assert_eq!(outcome.metrics.dev_records, 3);
        assert_eq!(outcome.failed().len(), 1);
        let ev = outcome
            .results
            .iter()
            .find_map(|r| r.science.as_ref())
            .unwrap();
        assert!(!ev.reference_passed);
        assert_eq!(ev.mutations.len(), 3);
        attest::save(&p, &signed).unwrap();
        assert_eq!(
            findings::sync_from_eval(&p, &outcome)
                .unwrap()
                .created
                .len(),
            1
        );
        let summary = report::summarize(&p).unwrap();
        assert_eq!(
            summary
                .blockers
                .iter()
                .any(|s| s.contains("Awaiting the researcher's ruling: 1 scientific")),
            !corrected
        );
        let md = report::render(&summary);
        assert!(
            md.contains("Study definition") && md.contains("3/3"),
            "{}",
            summary.science_text()
        );
        println!(
            "corrected={corrected} · differential {:?} · {}",
            outcome.tally(Layer::Differential),
            summary.science_text()
        );
        write(
            &base,
            if corrected {
                "corrected.md"
            } else {
                "shared-error.md"
            },
            &md,
        );
    };
    run(false);
    write(
        &root,
        "src/port.rs",
        &source.replace("cfg!(corrected)", "true"),
    );
    assert!(!report::summarize(&p)
        .unwrap()
        .science_text()
        .contains("3/3"));
    run(true);
    write(
        &root,
        "tests/acceptance/cases/calibration.yaml",
        &CASE.replace("up 3", "up 4"),
    );
    let changed = report::summarize(&p).unwrap();
    assert_eq!(changed.verdict, report::Verdict::Tampered);
    assert_eq!(changed.science_text(), "Scientific checks unverified");
    write(&root, "tests/acceptance/cases/calibration.yaml", CASE);
    fs::remove_file(key).unwrap();
    println!("Reports in {}", base.display());
}

#[test]
#[ignore = "requires DESeq2 1.48.1 via DESEQ2_OLD_LIB and DESeq2 1.52.0 in the default R library"]
fn deseq2_weighted_contrast() {
    let base = std::env::temp_dir().join(format!(
        "veriport-deseq2-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    let root = base.join("demo");
    template::init(&root, "DESeq2 weighted numeric contrast").unwrap();
    let p = Project::discover(&root).unwrap();
    let contract = fs::read_to_string(p.path("veriport/contract.yaml")).unwrap();
    write(
        &root,
        "veriport/contract.yaml",
        &contract
            .replace("require_science: false", "require_science: true")
            .replacen("  name: \"\"", "  name: DESeq2 1.48.1", 1)
            .replace("  language: rust", "  language: R\n  label: DESeq2 1.52.0"),
    );
    write(
        &root,
        "veriport/milestones.yaml",
        "milestones:\n  - id: M1\n    title: Weighted contrast\n",
    );
    let key = base.join("demo.key");
    let public = attest::keygen(&key).unwrap();
    write(
        &root,
        "veriport/evaluator.yaml",
        &format!("public_keys: ['{public}']\n"),
    );
    lock::approve(&p, "auto").unwrap();
    write(
        &root,
        "tests/fixtures/contrast/fixture.tsv",
        include_str!("../../../examples/science/deseq2/fixture.tsv"),
    );
    write(
        &root,
        "references/definition.md",
        include_str!("../../../examples/science/deseq2/definition.md"),
    );
    write(
        &root,
        "tests/acceptance/cases/contrast.yaml",
        include_str!("../../../examples/science/deseq2/case.yaml"),
    );
    write(
        &root,
        "src/contrast.R",
        include_str!("../../../examples/science/deseq2/contrast.R"),
    );
    write(
        &root,
        "tests/acceptance/candidate.yaml",
        "sources: ['src/**']\nbuild: ''\nunit: ''\nbin: src/contrast.R\n",
    );
    eval::capture(
        &p.root,
        "tests/fixtures/contrast",
        "tests/oracle/contrast",
        "Rscript --vanilla src/contrast.R 1.48.1 {input} {out}",
        0,
        false,
    )
    .unwrap();
    let selected = eval::validation::declarations(&p, None).unwrap();
    let audit = eval::validation::inspect(&p, &selected).unwrap();
    assert_eq!(audit.reference_alerts.len(), 1);
    assert!(audit.reference_alerts[0].contains("with_zero[1]"));
    println!("Before candidate evaluation: {:?}", audit.reference_alerts);
    let (_, survey) = steady::seal(&p).unwrap();
    assert_eq!(audit.reference_alerts, survey.relations.reference_alerts);
    let submission = attest::pack_submission(&p, &["src/**".into()]).unwrap();
    let signed =
        attest::evaluate_submission(&base.join("evaluator"), &submission, &key, "none").unwrap();
    assert_eq!(signed.trust(&[public]).unwrap(), attest::Trust::Independent);
    let outcome = signed.body().unwrap().outcome;
    println!("{:?}", outcome.results);
    assert_eq!(outcome.tally(Layer::Differential), (0, 1));
    assert_eq!(outcome.metrics.dev_concordance, Some(0.5));
    assert_eq!(outcome.tally(Layer::Science), (1, 1));
    assert!(
        !outcome
            .results
            .iter()
            .find_map(|r| r.science.as_ref())
            .unwrap()
            .reference_passed
    );
    attest::save(&p, &signed).unwrap();
    assert_eq!(
        findings::sync_from_eval(&p, &outcome)
            .unwrap()
            .created
            .len(),
        1
    );
    let summary = report::summarize(&p).unwrap();
    let md = report::render(&summary);
    assert!(md.contains("Negative binomial GLM"));
    assert!(md.contains("DESeq2 1.48.1 → DESeq2 1.52.0"));
    assert!(md.contains("0.64182") && md.contains("0.40592"));
    write(&base, "contrast.md", &md);
    fs::remove_file(key).unwrap();
    println!("{}\nReports in {}", summary.science_text(), base.display());
}
