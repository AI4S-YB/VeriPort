use std::{fs, path::Path};
use veriport_core::{
    attest, checks,
    eval::{self, Layer},
    findings, lock, report, steady, template, Project,
};

fn write(root: &Path, path: &str, contents: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, contents).unwrap();
}

const CASE: &str = include_str!("../../../examples/science/sign/case.yaml");

#[test]
fn invalid_controls_never_count_as_verified() {
    let dir = std::env::temp_dir().join(format!("veriport-control-{}", std::process::id()));
    let parse = |yaml: &str| {
        write(&dir, "tests/acceptance/cases/calibration.yaml", yaml);
        checks::load(&dir)
    };
    assert!(parse(CASE).is_ok());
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
    ] {
        assert!(parse(&CASE.replace(from, to)).is_err(), "{to}");
    }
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
                .any(|s| s.contains("Candidate failed")),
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
