//! Linux service boundary tests with an in-process test SSH shim. A test-only
//! runner exercises the dedicated-host ABI on the same machine.
use super::*;
use std::os::unix::fs::PermissionsExt;
use veriport_core::{attest, checks, isolation, launch, lock, project, Project};

fn executable(path: &Path, content: &str) {
    fs::write(path, content.replace("\r\n", "\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn restricted_runner_must_pass_probe_rebuild_and_sign_without_returning_private_output() {
    let lab = Lab::new("runner");
    let evaluator = lab.0.join("evaluator");
    let key = attest::keygen(&evaluator.join("evaluator.key")).unwrap();
    let store = lab.0.join("worker/isolated");
    fs::create_dir_all(&store).unwrap();
    fs::write(store.join(".holdout-version"), "test-v1").unwrap();
    executable(
        &lab.0.join("ssh"),
        r#"#!/bin/sh
set -eu
case "$*" in *StrictHostKeyChecking=yes*"-- eval veriport worker") ;; *) exit 20;; esac
export VERIPORT_SERVICE=evaluation VERIPORT_HOME="$VP_TEST/evaluator"
export VERIPORT_WORKER_ROOT="$VP_TEST/worker"
unset VERIPORT_EVALUATOR_KEY VERIPORT_DEDICATED_RUNNER
if test -x "$VP_TEST/runner"; then export VERIPORT_DEDICATED_RUNNER="$VP_TEST/runner"; fi
exec "$VP_CLI" worker
"#,
    );
    lab.write(
        project::CONTRACT,
        "reference: {name: echo}\nacceptance: {require_independent: true}\n",
    );
    lab.write(
        project::MILESTONES,
        "milestones: [{id: M1, title: Echo, oracle: stdout}]\n",
    );
    lab.write(attest::EVALUATOR,&format!("public_keys: ['{key}']\nremote: isolated\nssh: eval\npolicy_version: 2\nsandbox: none\nholdout_version: test-v1\n"));
    lab.write(checks::CANDIDATE_FILE,"sources: ['Cargo.toml', 'src/**']\nbuild: cp src/run.sh app\nunit: test -f app\nbin: app\n");
    lab.write("src/run.sh", "set -eu\ncat \"$1/item\"\n");
    lab.write(
        "tests/acceptance/cases/one.yaml",
        r#"cases:
 - id: h1
   milestone: M1
   input: holdout/h1/input
   run: sh {bin} {input}
   reference_run: holdout/h1/answer/RUN.json
   outputs: [{path: stdout.txt, oracle: holdout/h1/answer/stdout.txt}]
"#,
    );
    lab.run(
        &[
            "worth",
            "set",
            "--maintenance",
            "stale",
            "--maintenance-evidence",
            "demo",
            "--efficiency",
            "low",
            "--efficiency-evidence",
            "demo",
        ],
        true,
    );
    lab.run(&["approve", "--by", "fixture"], true);
    lab.run(&["seal"], true);
    let p = Project::discover(&lab.root()).unwrap();
    let contract = attest::contract_hash(&p).unwrap();
    lab.run(
        &[
            "env",
            "configure",
            "local",
            "--evaluator",
            "eval",
            "--sandbox",
            "none",
        ],
        true,
    );
    let check: Value = serde_json::from_str(&lab.run(&["env", "check"], false)).unwrap();
    let evaluator = &check[2];
    assert_eq!(evaluator["role"], "evaluation");
    assert_eq!(evaluator["detected"]["evaluator_key"], key);
    assert!(evaluator["problems"]
        .to_string()
        .contains("dedicated isolation runner unavailable"));
    assert!(!evaluator["problems"]
        .to_string()
        .contains("untrusted evaluator public key"));
    let scope = lab.env(&["preview", "--for", "evaluation"]);
    lab.run(
        &[
            "env",
            "authorize",
            scope["review"].as_str().unwrap(),
            "--for",
            "evaluation",
        ],
        true,
    );
    let failure = lab.run(&["submit"], false);
    assert!(failure.contains("dedicated runner"), "{failure}");
    let runner = lab.0.join("runner");
    executable(&runner, "#!/bin/sh\nexit 0\n");
    assert!(lab.run(&["submit"], false).contains("dedicated runner"));
    assert!(attest::load_all(&p).unwrap().0.is_empty());
    if isolation::probe().is_err() {
        eprintln!("No working bubblewrap. Negative runner checks completed.");
        return;
    }
    let refs = lab.0.join("programs");
    fs::create_dir_all(&refs).unwrap();
    executable(&refs.join("echo-items"), "#!/bin/sh\ncat \"$1/item\"\n");
    executable(
        &runner,
        &include_str!("test-runner.sh")
            .replace("@REFERENCES@", refs.to_str().unwrap())
            .replace("@BWRAP@", launch::which("bwrap").unwrap().to_str().unwrap()),
    );
    fs::write(store.join(".trusted-contract"), "0".repeat(64)).unwrap();
    let untrusted = lab.run(&["submit"], false);
    assert!(
        untrusted.contains("does not trust this contract"),
        "{untrusted}"
    );
    fs::write(store.join(".trusted-contract"), contract).unwrap();
    let missing = lab.run(&["submit"], false);
    assert!(missing.contains("holdout input missing"), "{missing}");
    assert!(attest::load_all(&p).unwrap().0.is_empty());
    let private = "fixture-private-marker-91\n";
    for folder in ["input", "answer"] {
        fs::create_dir_all(store.join("holdout/h1").join(folder)).unwrap();
    }
    fs::write(store.join("holdout/h1/input/item"), private).unwrap();
    fs::write(store.join("holdout/h1/answer/stdout.txt"), private).unwrap();
    let sha = lock::hash_file(&refs.join("echo-items")).unwrap();
    fs::write(store.join("holdout/h1/answer/RUN.json"),serde_json::json!({"command":"echo-items {input} {out}","program_sha256":sha,"runs":2,"exit_code":0}).to_string()).unwrap();
    let result = lab.run(&["submit"], true);
    assert!(result.contains("Verified restricted evaluator"), "{result}");
    let (records, bad) = attest::load_all(&p).unwrap();
    assert!(bad.is_empty() && records.len() == 1);
    let record = &records[0];
    assert_eq!(record.trust, attest::Trust::Independent);
    assert!(record.body.snapshot.dedicated_runner && record.body.snapshot.isolation_tested);
    assert_eq!(record.body.outcome.cases_run, 1);
    assert!(record.body.outcome.metrics.time_ratio.is_some());
    assert!(record.body.outcome.results.iter().all(|r| r.passed));
    lab.write("src/run.sh", "cat \"$1/item\" >&2\nexit 1\n");
    let failed = lab.run(&["submit"], false);
    assert!(!failed.contains(private.trim()));
    let (records, bad) = attest::load_all(&p).unwrap();
    assert!(bad.is_empty() && records.len() == 2);
    assert!(records
        .iter()
        .any(|r| r.body.outcome.results.iter().any(|x| !x.passed)));
    for file in lock::walk(&p.path(attest::ATTESTATIONS_DIR)).unwrap() {
        assert!(
            !fs::read_to_string(p.path(attest::ATTESTATIONS_DIR).join(file))
                .unwrap()
                .contains(private.trim())
        );
    }
}
