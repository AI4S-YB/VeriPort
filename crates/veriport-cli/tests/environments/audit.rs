use super::*;
use std::{collections::BTreeMap, time::SystemTime};
use veriport_core::{attest, checks, lock, project, Project};

const ONE: &str = "tests/oracle/m10/RUN.json";
const TWO: &str = "tests/oracle/m10-trace/RUN.json";
const FIRST: &str = r#"{"command":"wsl.exe -d Ubuntu -- /home/demo/ref /mnt/c/in","seconds":1.2}"#;
const SECOND: &str = r#"{"command":"C:\\old\\ref.exe --trace","seconds":2.5}"#;

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Option<String>, SystemTime)> {
    fn visit(path: &Path, files: &mut BTreeMap<PathBuf, (Option<String>, SystemTime)>) {
        let meta = fs::symlink_metadata(path).unwrap();
        let digest = meta.is_file().then(|| lock::hash_file(path).unwrap());
        files.insert(path.into(), (digest, meta.modified().unwrap()));
        if meta.is_dir() {
            for child in fs::read_dir(path).unwrap() {
                visit(&child.unwrap().path(), files);
            }
        }
    }
    let mut files = BTreeMap::new();
    visit(root, &mut files);
    files
}

fn legacy(name: &str) -> Lab {
    let lab = Lab::new(name);
    lab.write(ONE, FIRST);
    lab.write(TWO, SECOND);
    lab.write(
        "tests/oracle/portable/RUN.json",
        &serde_json::json!({"command":"upper {input} {out}","program_sha256":"a".repeat(64)})
            .to_string(),
    );
    lab.write("tests/fixtures/中文 数据/records", "AAA\n");
    lab.write("tests/fixtures/copy/records", "AAA\n");
    lab.write("holdout/private/sentinel", "not public");
    lab.write("veriport/.actor", "9999999999 validator\n");
    lab.write(project::REPORT, "the exact original report\r\n");
    lab.write(
        project::CONTRACT,
        "reference: {name: demo}\nacceptance: {require_independent: true}\n",
    );
    lab.write(
        project::MILESTONES,
        "milestones: [{id: M1}, {id: M9}, {id: M10}]\n",
    );
    lab.write(attest::EVALUATOR, "public_keys: []\nremote: ''\n");
    lab.write(
        checks::CANDIDATE_FILE,
        "sources: ['Cargo.toml', 'src/**']\nbuild: 'echo unexpected > changed'\n",
    );
    record_lock(&lab);
    lab
}

// Recreate an old lock without creating a vault, a publisher or a job.
fn record_lock(lab: &Lab) {
    let p = Project::discover(&lab.root()).unwrap();
    let guard = p.guard().unwrap();
    let evidence = lock::glob_set(&guard.lock.evidence).unwrap();
    let entries = |paths: Vec<String>| {
        paths
            .into_iter()
            .map(|s| {
                let h = lock::hash_file(&p.path(&s)).unwrap();
                (s, h)
            })
            .collect()
    };
    let original = lock::LockFile {
        version: 1,
        contract: Some(lock::ContractLock {
            approved_by: "legacy-reviewer".into(),
            approved_at: "2026-01-01".into(),
            files: entries(guard.lock.contract),
        }),
        evidence: entries(
            lock::walk(&p.root)
                .unwrap()
                .into_iter()
                .filter(|s| evidence.is_match(s))
                .collect(),
        ),
        ..Default::default()
    };
    lab.write(project::LOCK, &serde_json::to_string(&original).unwrap());
}

fn json(lab: &Lab, args: &[&str], ok: bool) -> Value {
    let text = lab.run(args, ok);
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e} {text}"))
}

#[test]
fn audit_and_recovery_preview_are_offline_and_preserve_actor_reports_and_user_state() {
    let lab = legacy("offline");
    lab.run(
        &[
            "env",
            "configure",
            "windows-linux",
            "--execution",
            "not-contacted",
        ],
        true,
    );
    let a = snapshot(&lab.0);
    let r = json(&lab, &["audit", "--json"], true);
    assert_eq!(r["references"]["total"], 3);
    assert_eq!(r["references"]["wsl"].as_array().unwrap().len(), 1);
    assert_eq!(r["references"]["absolute"].as_array().unwrap().len(), 2);
    assert_eq!(
        r["references"]["portable_declarations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(r["approved_by"], "legacy-reviewer");
    assert_eq!(r["evaluation_only"].as_array().unwrap().len(), 2);
    assert_eq!(r["blockers"], serde_json::json!([]));
    assert!(lab
        .run(&["--lang", "zh", "audit"], true)
        .contains("只读体检"));
    assert_eq!(
        json(&lab, &["recover", "--dry-run"], true),
        serde_json::json!([])
    );
    assert_eq!(snapshot(&lab.0), a);
}

#[test]
fn diagnose_multiple_independent_migration_issues_even_with_a_broken_manifest() {
    let lab = legacy("issues");
    lab.write("Cargo.toml","[package]\nname='demo'\nversion='0.1.0'\n[[test]]\nname='m1'\npath='tests/unit/m1_tests.rs'\n");
    lab.write(
        "tests/unit/m1_tests.rs",
        r#"const INPUT:&str="tests/fixtures/m1-core/records";"#,
    );
    lab.write(
        "decisions/queue.md",
        "| Q5 | M10 integrity |\n| Q5 | M1 order |\n",
    );
    lab.write(
        "veriport/branches.json",
        r#"{"M1":{"dir":"work-one","conflicts":["src/main.rs"]}}"#,
    );
    lab.write("tests/acceptance/cases/incomplete.yaml", "cases: [");
    let case = |id: &str, m: &str| {
        format!(" - id: {id}\n   milestone: {m}\n   input: tests/fixtures/old\n   run: old\n   outputs: [{{path: file, oracle: tests/oracle/m10/file}}]\n")
    };
    lab.write(
        "tests/acceptance/cases/mixed.yaml",
        &format!("cases:\n{}{}", case("alpha", "M9"), case("beta", "M10")),
    );
    lab.write(
        "tests/acceptance/cases/duplicate.yaml",
        &format!("cases:\n{}", case("alpha", "M9")),
    );
    lab.write(ONE, "different bytes");
    fs::remove_file(lab.root().join(TWO)).unwrap();
    let before = snapshot(&lab.0);
    let r = json(&lab, &["audit", "--json"], false);
    assert_eq!(r["open_branches"]["M1"], "work-one");
    assert_eq!(r["damage"].as_array().unwrap().len(), 2);
    assert_eq!(
        r["duplicate_questions"]["Q5"],
        serde_json::json!(["| Q5 | M10 integrity |", "| Q5 | M1 order |"])
    );
    for expected in [
        "Q5",
        "m1_tests.rs",
        "incomplete.yaml",
        "alpha",
        "conflicts",
        "recover --dry-run",
    ] {
        assert!(r["blockers"].to_string().contains(expected), "{r}");
    }
    for expected in ["tests/fixtures/m1-core", "mixed.yaml"] {
        assert!(r["review"].to_string().contains(expected), "{r}");
    }
    assert_eq!(snapshot(&lab.0), before);
    lab.write(project::LOCK, "{");
    let r = json(&lab, &["audit", "--json"], false);
    assert!(r["blockers"].to_string().contains("lock.json"));
    assert_eq!(r["duplicate_questions"]["Q5"].as_array().unwrap().len(), 2);
    lab.run(&["backup-evidence", "--to", "../impossible"], false);
    assert!(!lab.0.join("impossible").exists());
}

#[test]
fn public_backup_restores_only_original_bytes_and_keeps_legacy_signatures() {
    let lab = legacy("backup");
    let key = lab.0.join("private.key");
    let public = attest::keygen(&key).unwrap();
    lab.write(
        attest::EVALUATOR,
        &format!("public_keys: ['{public}']\nremote: demo\n"),
    );
    record_lock(&lab);
    let p = Project::discover(&lab.root()).unwrap();
    let signed = attest::sign(
        &attest::Body {
            version: 1,
            evidence_intact: true,
            contract: attest::contract_hash(&p).unwrap(),
            candidate: attest::candidate_hash(
                &p.root,
                &checks::candidate(&p.root).unwrap().sources,
            )
            .unwrap(),
            ..Default::default()
        },
        Some(&key),
    )
    .unwrap();
    lab.write(
        "validation/attestations/old.json",
        &serde_json::to_string(&signed).unwrap(),
    );
    let before = snapshot(&p.root);
    lab.run(&["backup-evidence", "--to", "inside"], false);
    let export = json(&lab, &["backup-evidence", "--to", "../archive"], true);
    assert!(export["files"].as_u64().unwrap() > export["distinct_objects"].as_u64().unwrap());
    lab.run(&["backup-evidence", "--to", "../archive"], false);
    let archive = lab.0.join("archive");
    let index: Value =
        serde_json::from_slice(&fs::read(archive.join("veriport-evidence.json")).unwrap()).unwrap();
    assert!(!index.to_string().contains("holdout"));
    let secret_hash = lock::hash_file(&p.path("holdout/private/sentinel")).unwrap();
    assert!(!lock::walk(&archive)
        .unwrap()
        .iter()
        .any(|path| path.ends_with(&secret_hash)));
    let info = json(&lab, &["audit", "--from", "../archive", "--json"], true);
    assert_eq!(info["backup_matches"], info["public_files"]);
    assert_eq!(info["attestations"][0]["independent"], true);
    assert!(info["attestations"][0]["requires_retest"].is_null());
    assert_eq!(snapshot(&p.root), before);
    let original = fs::read(p.path(project::LOCK)).unwrap();
    let report = fs::read(p.path(project::REPORT)).unwrap();
    let proof = fs::read(p.path("validation/attestations/old.json")).unwrap();
    lab.write(ONE, "bad");
    fs::remove_file(p.path(TWO)).unwrap();
    let second = index["files"][TWO].as_str().unwrap();
    let blob = archive.join("objects").join(&second[..2]).join(second);
    fs::write(&blob, "nearly the same").unwrap();
    let damaged = snapshot(&lab.0);
    let r = json(&lab, &["audit", "--from", "../archive", "--json"], false);
    assert_eq!(
        r["backup_matches"].as_u64().unwrap() + 1,
        r["public_files"].as_u64().unwrap()
    );
    let plan = json(
        &lab,
        &["recover", "--dry-run", "--from", "../archive"],
        true,
    );
    assert_eq!(plan.as_array().unwrap().len(), 2);
    assert_eq!(
        plan.as_array()
            .unwrap()
            .iter()
            .filter(|row| row["source"].is_string())
            .count(),
        1
    );
    assert_eq!(snapshot(&lab.0), damaged);
    lab.run(&["backup-evidence", "--to", "../incomplete"], false);
    assert!(!lab.0.join("incomplete").exists());
    lab.run(&["recover", "--apply", "--from", "../archive"], false);
    lab.run(&["check"], false);
    assert_eq!(fs::read_to_string(p.path(ONE)).unwrap(), FIRST);
    assert!(!p.path(TWO).exists());
    assert_eq!(fs::read(p.path(project::LOCK)).unwrap(), original);
    fs::write(blob, SECOND).unwrap();
    lab.run(&["recover", "--apply", "--from", "../archive"], true);
    lab.run(&["check"], true);
    assert_eq!(fs::read_to_string(p.path(TWO)).unwrap(), SECOND);
    assert_eq!(fs::read(p.path(project::LOCK)).unwrap(), original);
    assert_eq!(fs::read(p.path(project::REPORT)).unwrap(), report);
    assert_eq!(
        fs::read(p.path("validation/attestations/old.json")).unwrap(),
        proof
    );
    let vault = lab.0.join("user/vault");
    assert!(lock::walk(&vault)
        .unwrap()
        .iter()
        .any(|path| fs::read(vault.join(path)).unwrap() == b"bad"));
    let r = json(&lab, &["audit", "--json"], true);
    assert_eq!(r["attestations"][0]["independent"], true);
    lab.write("src/main.rs", "fn main(){println!(\"revision\");}");
    let r = json(&lab, &["audit", "--json"], true);
    assert_eq!(r["attestations"][0]["requires_retest"], "source changed");
}

#[test]
fn no_key_exports_or_silent_migration_of_foreign_or_unsafe_state() {
    let lab = legacy("untrusted");
    lab.write(
        "tests/fixtures/key-as-data",
        "-----BEGIN PRIVATE KEY-----\nsynthetic\n",
    );
    record_lock(&lab);
    lab.run(&["backup-evidence", "--to", "../bundle"], false);
    assert!(!lab.0.join("bundle").exists());
    lab.write("veriport/.publisher.busy", "other-os@different-machine");
    lab.write(
        "veriport/.validations.busy",
        r#"[{"id":"pending","run":"","milestone":"M10","expires":9999999999}]"#,
    );
    lab.write(
        "validation/attestations/untrusted.json",
        r#"{"signature":"invalid","payload":"{}","public_key":"invalid"}"#,
    );
    let initial = snapshot(&lab.0);
    let r = json(&lab, &["audit", "--json"], false);
    assert!(r["blockers"].to_string().contains("other-os"));
    assert!(r["blockers"].to_string().contains("validator"));
    assert!(r["review"].to_string().contains("untrusted.json"));
    assert_eq!(snapshot(&lab.0), initial);
}
